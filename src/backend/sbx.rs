use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use serde::Deserialize;
use serde::de::DeserializeOwned;

use std::path::Path;

use super::{
    CopyOut, CreateSpec, CustomSecret, CustomSecretSpec, ExecOutput, ExecSpec, KitValidation,
    Location, NetworkRule, SandboxBackend, SandboxDetail, SandboxInfo, SbxLog, ScopedSecret,
    SecretSource, Stdin, TemplateImage, check_template_tag,
};

/// Shells out to the `sbx` CLI on PATH, for sandboxes on this machine or, in the cloud instance,
/// in Docker Cloud Sandboxes: every call of that one takes `--cloud` (P3 (a), decision 262(c)).
#[derive(Debug, Default, Clone, Copy)]
pub struct SbxBackend {
    location: Location,
}

impl SbxBackend {
    pub const LOCAL: SbxBackend = SbxBackend {
        location: Location::Local,
    };
    pub const CLOUD: SbxBackend = SbxBackend {
        location: Location::Cloud,
    };

    /// The instance for sandboxes at `location`.
    pub fn at(location: Location) -> &'static SbxBackend {
        match location {
            Location::Local => &Self::LOCAL,
            Location::Cloud => &Self::CLOUD,
        }
    }

    /// `sbx`, with `--cloud` before the subcommand in the cloud instance, building any kit with
    /// sbxm's builder (P4: every call, though only kit builds read it).
    fn command(&self) -> Command {
        let mut command = Command::new("sbx");
        command.env("BUILDX_BUILDER", super::BUILDER);
        if self.location == Location::Cloud {
            command.arg("--cloud");
        }
        command
    }

    /// `sbx version --json`, never with `--cloud`: the version is the client binary's, the same
    /// for both instances, and a cloud preflight's version check (P12) comes before the cloud is
    /// asked anything (`sbx --cloud version` was never captured, P2).
    fn version_command(&self) -> Command {
        let mut command = Self::LOCAL.command();
        command.args(version_args());
        command
    }

    /// `sbx ls --json`, with `--cloud` in the cloud instance.
    fn ls_command(&self) -> Command {
        let mut command = self.command();
        command.args(["ls", "--json"]);
        command
    }

    /// `sbx ls --json`'s output; a failing `ls` is an error with `sbx`'s own message. Signed out,
    /// `ls` run from a terminal starts the interactive sign-in and waits; with stdin closed it
    /// fails at once with `Not authenticated to Docker` (issue 445), which the sign-in check needs.
    fn ls_json(&self) -> Result<String> {
        let output = unprompted_output(self.ls_command()).context(SBX_MISSING)?;
        if !output.status.success() {
            bail!(
                "`sbx ls --json` failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Runs `sbx <args>` with the terminal attached, so `sbx`'s own progress
    /// and errors reach the user.
    fn run_sbx<I, S>(&self, args: I, sandbox: &str) -> Result<()>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let args: Vec<OsString> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
        let verb = args[0].to_string_lossy().into_owned();
        let status = self.command().args(&args).status().context(SBX_MISSING)?;
        if !status.success() {
            bail!("`sbx {verb}` failed for sandbox {sandbox} ({status})");
        }
        Ok(())
    }

    /// Refuses a call whose command line or output only the cloud has.
    fn cloud_only(&self, what: &str) -> Result<()> {
        if self.location == Location::Local {
            bail!("`sbx {what}` of one sandbox's network rules is only run in the cloud here");
        }
        Ok(())
    }

    /// Runs `sbx <args>` with stdin closed, so a question `sbx` asks (S11: `template save` on a
    /// running sandbox, `template rm` without `--force`) fails instead of waiting.
    fn run_sbx_unprompted<S: AsRef<std::ffi::OsStr>>(&self, args: &[S]) -> Result<()> {
        let output = self
            .command()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .context(SBX_MISSING)?;
        if !output.status.success() {
            let shown: Vec<_> = args.iter().map(|a| a.as_ref().to_string_lossy()).collect();
            bail!(
                "`sbx {}` failed ({}): {}",
                shown.join(" "),
                output.status,
                failure_reason(&output.stdout, &output.stderr)
            );
        }
        Ok(())
    }
}

/// Runs `command` with its stdout and stderr piped and copied by [`copy_lines`] to the screen and
/// `log` as they come (issue 114); its stdin is left as the caller set it. Returns how it exited
/// and the end of its stderr, for the error.
fn run_copying(
    mut command: Command,
    show_err: bool,
    log: SbxLog,
) -> std::io::Result<(std::process::ExitStatus, StderrTail)> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut kept = StderrTail::default();
    if let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) {
        // Through the screen: a loop child's goes to its log, masked (issue 667).
        let (mut out, mut err) = (crate::screen::stdout(), crate::screen::stderr());
        copy_lines(
            stdout,
            stderr,
            show_err,
            log,
            (&mut out, &mut err),
            &mut kept,
        );
    }
    let status = child.wait()?;
    Ok((status, kept))
}

/// Copies an `sbx` child's `stdout` and `stderr` line by line, in the order the lines come
/// (issue 114): a stdout line to `screens.0` and `log`; a stderr line into `kept`, for the error,
/// and, with `show_err`, to `screens.1` and `log` (nothing goes to the log that the screen did not
/// show). A last line with no newline is still copied.
fn copy_lines(
    stdout: impl Read + Send,
    stderr: impl Read + Send,
    show_err: bool,
    log: SbxLog,
    screens: (&mut dyn Write, &mut dyn Write),
    kept: &mut StderrTail,
) {
    let (screen_out, screen_err) = screens;
    let (sent, lines) = std::sync::mpsc::channel::<(bool, Vec<u8>)>();
    std::thread::scope(|scope| {
        let pipes: [(bool, Box<dyn Read + Send>); 2] =
            [(false, Box::new(stdout)), (true, Box::new(stderr))];
        for (is_err, pipe) in pipes {
            let sent = sent.clone();
            scope.spawn(move || {
                let mut pipe = std::io::BufReader::new(pipe);
                loop {
                    let mut line = Vec::new();
                    match std::io::BufRead::read_until(&mut pipe, b'\n', &mut line) {
                        Ok(0) => break,
                        Ok(_) => {
                            if sent.send((is_err, line)).is_err() {
                                break;
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            });
        }
        // Both readers' senders gone ends the lines: both pipes are closed.
        drop(sent);
        for (is_err, line) in lines {
            if is_err {
                kept.push(&line);
                if !show_err {
                    continue;
                }
            }
            let screen: &mut dyn Write = if is_err { screen_err } else { screen_out };
            let _ = screen.write_all(&line);
            let _ = screen.flush();
            if let Some(log) = log {
                let text = String::from_utf8_lossy(&line);
                log(text.trim_end_matches('\n').trim_end_matches('\r'));
            }
        }
    });
}

/// Runs `command` with stdin closed and its output captured, whatever stdin it was set up with:
/// `sbx` can't wait on a question (or a sign-in flow) the user never sees.
fn unprompted_output(mut command: Command) -> std::io::Result<std::process::Output> {
    command.stdin(Stdio::null()).output()
}

impl SandboxBackend for SbxBackend {
    fn located(&self, location: Location) -> &dyn SandboxBackend {
        Self::at(location)
    }

    /// `sbx create`, with stdin attached and its output copied to the screen and `log` (issue
    /// 114); a failure's error carries the end of what `sbx` said on stderr (issue 556).
    fn create(&self, spec: &CreateSpec, log: SbxLog) -> Result<()> {
        let mut command = self.command();
        command.args(create_args(spec, self.location)?);
        let (status, kept) = run_copying(command, true, log).context(SBX_MISSING)?;
        if !status.success() {
            bail!(
                "{}",
                create_failed(&spec.name, &status.to_string(), &kept.kept)
            );
        }
        Ok(())
    }

    fn copy_in(&self, sandbox: &str, host: &Path, path: &str) -> Result<()> {
        self.run_sbx_unprompted(&copy_in_args(sandbox, host, path))
    }

    fn copy_out(&self, sandbox: &str, path: &str, host: &Path) -> Result<CopyOut> {
        let output = self
            .command()
            .args(copy_out_args(sandbox, path, host))
            .stdin(Stdio::null())
            .output()
            .context(SBX_MISSING)?;
        copy_out_result(output.status.success(), &output.stdout, &output.stderr)
            .with_context(|| format!("cannot copy {sandbox}:{path} out of the sandbox"))
    }

    fn list(&self) -> Result<Vec<SandboxInfo>> {
        parse_ls(&self.ls_json()?)
    }

    fn list_detailed(&self) -> Result<Vec<SandboxDetail>> {
        parse_ls_detailed(&self.ls_json()?)
    }

    fn list_with_created_at(&self) -> Result<Vec<SandboxDetail>> {
        self.list_detailed()
    }

    fn stop(&self, name: &str) -> Result<()> {
        self.run_sbx(stop_args(name), name)
    }

    fn remove(&self, name: &str, log: SbxLog) -> Result<()> {
        // sbx's own "sandbox not found" is held back: callers check `list` and treat a sandbox
        // that is already gone as removed, so printing it would be alarming noise.
        let mut command = self.command();
        command.args(remove_args(name)).stdin(Stdio::null());
        let (status, kept) = run_copying(command, false, log).context(SBX_MISSING)?;
        if !status.success() {
            bail!(
                "`sbx rm` failed for sandbox {name} ({status}): {}",
                String::from_utf8_lossy(&kept.kept).trim()
            );
        }
        Ok(())
    }

    fn attach(&self, name: &str) -> Result<()> {
        self.run_sbx(attach_args(name), name)
    }

    fn secret_services(&self) -> Result<Vec<String>> {
        let output = self
            .command()
            .args(secret_ls_args())
            .output()
            .context(SBX_MISSING)?;
        if !output.status.success() {
            bail!(
                "`sbx secret ls --json` failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        parse_secret_ls(&String::from_utf8_lossy(&output.stdout))
    }

    fn version(&self) -> Result<String> {
        let output = self.version_command().output().context(SBX_MISSING)?;
        if !output.status.success() {
            bail!(
                "`sbx version --json` failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        parse_version(&String::from_utf8_lossy(&output.stdout))
    }

    fn exec(&self, sandbox: &str, spec: &ExecSpec) -> Result<ExecOutput> {
        let mut child = self
            .command()
            .args(exec_args(sandbox, spec))
            .stdin(match spec.stdin {
                Stdin::Closed => Stdio::null(),
                Stdin::Piped(_) => Stdio::piped(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context(SBX_MISSING)?;
        // Written from a thread so a large input can't deadlock against the
        // output pipes; dropping the handle closes stdin.
        let writer = match (&spec.stdin, child.stdin.take()) {
            (Stdin::Piped(text), Some(mut pipe)) => {
                let text = text.clone();
                Some(std::thread::spawn(move || pipe.write_all(text.as_bytes())))
            }
            _ => None,
        };
        let output = child.wait_with_output()?;
        if let Some(writer) = writer {
            // A broken pipe only means the command didn't read its stdin.
            let _ = writer.join();
        }
        Ok(ExecOutput {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            exit_code: output.status.code(),
        })
    }

    fn skills(&self) -> Result<serde_json::Value> {
        let output = self
            .command()
            .args(skills_args())
            .output()
            .context(SBX_MISSING)?;
        if !output.status.success() {
            bail!(
                "`sbx skills ls --json` failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        parse_json(
            &String::from_utf8_lossy(&output.stdout),
            "sbx skills ls --json",
        )
    }

    fn validate_kit(&self, dir: &Path) -> Result<KitValidation> {
        // Exits non-zero for an invalid kit but still prints the JSON result.
        let output = self
            .command()
            .args(validate_args(dir))
            .output()
            .context(SBX_MISSING)?;
        parse_validate(&String::from_utf8_lossy(&output.stdout)).with_context(|| {
            format!(
                "`sbx kit validate` failed for {} ({}): {}",
                dir.display(),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )
        })
    }

    fn template_save(&self, sandbox: &str, tag: &str) -> Result<()> {
        self.run_sbx_unprompted(&template_save_args(sandbox, tag))
    }

    fn template_ls(&self) -> Result<Vec<TemplateImage>> {
        let output = self
            .command()
            .args(template_ls_args())
            .stdin(Stdio::null())
            .output()
            .context(SBX_MISSING)?;
        if !output.status.success() {
            bail!(
                "`sbx template ls --json` failed ({}): {}",
                output.status,
                failure_reason(&output.stdout, &output.stderr)
            );
        }
        parse_template_ls(&String::from_utf8_lossy(&output.stdout))
    }

    fn template_rm(&self, tag: &str) -> Result<()> {
        self.run_sbx_unprompted(&template_rm_args(tag)?)
    }

    fn network_rules(&self, sandbox: &str) -> Result<Vec<NetworkRule>> {
        let output = self
            .command()
            .args(policy_ls_args(sandbox))
            .stdin(Stdio::null())
            .output()
            .context(SBX_MISSING)?;
        if !output.status.success() {
            bail!(
                "`sbx policy ls {sandbox} --json` failed ({}): {}",
                output.status,
                failure_reason(&output.stdout, &output.stderr)
            );
        }
        parse_policy_ls(&String::from_utf8_lossy(&output.stdout))
    }

    fn cloud_allowed_hosts(&self, sandbox: &str) -> Result<Vec<String>> {
        self.cloud_only("policy ls")?;
        let output = self
            .command()
            .args(cloud_policy_ls_args(sandbox))
            .stdin(Stdio::null())
            .output()
            .context(SBX_MISSING)?;
        if !output.status.success() {
            bail!(
                "`sbx --cloud policy ls {sandbox} --json` failed ({}): {}",
                output.status,
                failure_reason(&output.stdout, &output.stderr)
            );
        }
        parse_cloud_policy_ls(&String::from_utf8_lossy(&output.stdout))
    }

    fn cloud_deny_host(&self, sandbox: &str, host: &str) -> Result<()> {
        self.cloud_only("policy deny")?;
        self.run_sbx_unprompted(&cloud_policy_deny_args(sandbox, host))
    }

    fn cloud_policy_mode(&self) -> Result<String> {
        self.cloud_only("policy ls")?;
        let output = self
            .command()
            .args(cloud_account_policy_ls_args())
            .stdin(Stdio::null())
            .output()
            .context(SBX_MISSING)?;
        if !output.status.success() {
            bail!(
                "`sbx --cloud policy ls --json` failed ({}): {}",
                output.status,
                failure_reason(&output.stdout, &output.stderr)
            );
        }
        parse_cloud_policy_mode(&String::from_utf8_lossy(&output.stdout))
    }

    fn custom_secrets(&self) -> Result<Vec<CustomSecret>> {
        let output = self
            .command()
            .args(secret_ls_args())
            .stdin(Stdio::null())
            .output()
            .context(SBX_MISSING)?;
        if !output.status.success() {
            bail!(
                "`sbx secret ls --json` failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        parse_custom_secrets(&String::from_utf8_lossy(&output.stdout))
    }

    fn set_custom_secret(&self, spec: &CustomSecretSpec) -> Result<()> {
        let args = set_custom_args(spec);
        let output = self
            .command()
            .args(&args)
            .stdin(Stdio::null())
            .output()
            .context(SBX_MISSING)?;
        if !output.status.success() {
            // `sbx` verifies the helper by running it, so its output is never repeated here: it
            // could carry the token (decision 36).
            bail!(
                "`sbx {}` failed ({}); run it yourself to see why",
                args.join(" "),
                output.status
            );
        }
        Ok(())
    }

    fn remove_custom_secret(&self, placeholder: &str, sandbox: &str) -> Result<()> {
        let args = remove_custom_args(placeholder, sandbox);
        let output = self
            .command()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .context(SBX_MISSING)?;
        if output.status.success() || custom_secret_absent(&output.stdout, &output.stderr) {
            return Ok(());
        }
        bail!(
            "`sbx {}` failed ({}): {}",
            args.join(" "),
            output.status,
            failure_reason(&output.stdout, &output.stderr)
        )
    }

    fn set_scoped_secret(&self, sandbox: &str, secret: &ScopedSecret) -> Result<()> {
        let args = set_scoped_args(self.location, sandbox, secret)?;
        let output = self
            .command()
            .args(&args)
            .stdin(Stdio::null())
            .output()
            .context(SBX_MISSING)?;
        if !output.status.success() {
            bail!(
                "{}",
                set_scoped_failed(sandbox, secret, &output.status.to_string())
            );
        }
        Ok(())
    }

    fn scoped_secrets(&self, sandbox: &str) -> Result<Vec<String>> {
        let output = self
            .command()
            .args(secret_ls_args())
            .stdin(Stdio::null())
            .output()
            .context(SBX_MISSING)?;
        if !output.status.success() {
            bail!(
                "`sbx secret ls --json` failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        parse_scoped_secrets(&String::from_utf8_lossy(&output.stdout), sandbox)
    }

    fn remove_secret(&self, service: &str, sandbox: &str) -> Result<()> {
        let args = remove_secret_args(service, sandbox);
        let output = self
            .command()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .context(SBX_MISSING)?;
        if output.status.success() || secret_gone(&output.stdout, &output.stderr) {
            return Ok(());
        }
        bail!(
            "`sbx {}` failed ({}): {}",
            args.join(" "),
            output.status,
            failure_reason(&output.stdout, &output.stderr)
        )
    }
}

/// `sbx --cloud secret set-custom` for one sandbox, by value and without a placeholder (`sbx`
/// makes it, `sbx-cloud-secret-set-custom.txt`): the form the capture run used (P2). Refused on
/// the local instance, where a value comes from `--command` or `--ref` (S9) and `--command` is
/// local-only in the cloud (S14 Q2).
fn set_scoped_args(
    location: Location,
    sandbox: &str,
    secret: &ScopedSecret,
) -> Result<Vec<String>> {
    if location == Location::Local {
        bail!(
            "a secret scoped to {sandbox} by its value ({} for {}) can be stored only in the \
             cloud; on this machine `sbx secret set-custom` takes `--command` or `--ref`",
            secret.env,
            secret.host
        );
    }
    Ok([
        "secret",
        "set-custom",
        "--host",
        &secret.host,
        "--env",
        &secret.env,
        "--value",
        &secret.value,
        "--sandbox",
        sandbox,
    ]
    .map(str::to_owned)
    .into())
}

/// The error of a scoped secret `sbx` refused to store: names the secret and the sandbox, never
/// the command line (it carries the value) and never `sbx`'s output (it could).
fn set_scoped_failed(sandbox: &str, secret: &ScopedSecret, status: &str) -> String {
    format!(
        "`sbx --cloud secret set-custom` failed ({status}) for {} on {} scoped to {sandbox}; its \
         output isn't repeated here, as it could carry the value",
        secret.env, secret.host
    )
}

/// `sbx secret rm <service> --sandbox <sandbox> -f`, the form the capture run used (P2 point 6).
fn remove_secret_args<'a>(service: &'a str, sandbox: &'a str) -> [&'a str; 6] {
    ["secret", "rm", service, "--sandbox", sandbox, "-f"]
}

/// `sbx secret rm` answered that the secret is already gone (`sbx-cloud-secret-rm-not-found.txt`,
/// sbx 0.46.0): what the caller wanted.
fn secret_gone(stdout: &[u8], stderr: &[u8]) -> bool {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(stdout),
        String::from_utf8_lossy(stderr)
    );
    text.contains("sbxcloud: not found")
}

/// The service names of `sbx secret ls --json`'s `secrets` entries scoped to `sandbox`
/// (`sbx-cloud-secret-ls.json`, sbx 0.46.0, the same shape on 0.55.2); the masked values are never
/// read. The `global`
/// scope is every sandbox's, never one sandbox's name, so nothing is ever listed for it: the
/// caller removes what this lists.
fn parse_scoped_secrets(json: &str, sandbox: &str) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct SecretLs {
        secrets: Vec<Secret>,
    }
    #[derive(Deserialize)]
    struct Secret {
        scope: String,
        name: String,
    }
    let ls: SecretLs = parse_json(json, "sbx secret ls --json")?;
    if sandbox == "global" {
        return Ok(Vec::new());
    }
    Ok(ls
        .secrets
        .into_iter()
        .filter(|s| s.scope == sandbox)
        .map(|s| s.name)
        .collect())
}

/// `sbx secret set-custom` for one sandbox, the value's source by `--command` or `--ref`.
fn set_custom_args(spec: &CustomSecretSpec) -> Vec<String> {
    let mut args: Vec<String> = [
        "secret",
        "set-custom",
        "--sandbox",
        &spec.sandbox,
        "--host",
        &spec.host,
        "--env",
        &spec.env,
        "--placeholder",
        &spec.placeholder,
    ]
    .map(str::to_owned)
    .into();
    match &spec.source {
        SecretSource::Command(path) => {
            args.extend(["--command".to_owned(), path.display().to_string()])
        }
        SecretSource::Ref(reference) => args.extend(["--ref".to_owned(), reference.clone()]),
    }
    args
}

/// By `--placeholder`, never positionally (a positional argument is a service name) and never
/// `--all` (it removes the real secrets too; S9).
fn remove_custom_args<'a>(placeholder: &'a str, sandbox: &'a str) -> [&'a str; 7] {
    [
        "secret",
        "rm",
        "--placeholder",
        placeholder,
        "--sandbox",
        sandbox,
        "-f",
    ]
}

/// `sbx secret rm` answered that the secret is already gone (S12: removing the sandbox had
/// removed it), which is what the caller wanted.
fn custom_secret_absent(stdout: &[u8], stderr: &[u8]) -> bool {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(stdout),
        String::from_utf8_lossy(stderr)
    );
    text.to_lowercase().contains("no custom secret found")
}

/// The `custom_secrets` array of `sbx secret ls --json` (S9).
fn parse_custom_secrets(json: &str) -> Result<Vec<CustomSecret>> {
    #[derive(Deserialize)]
    struct SecretLs {
        #[serde(default)]
        custom_secrets: Vec<CustomSecret>,
    }
    let ls: SecretLs = parse_json(json, "sbx secret ls --json")?;
    Ok(ls.custom_secrets)
}

/// How many bytes of `sbx create`'s stderr its error keeps, from the end.
const STDERR_KEPT: usize = 2000;

/// The end of `sbx create`'s stderr so far: at most twice [`STDERR_KEPT`] bytes plus one read.
/// Only whole words are kept: a word whose start was dropped is dropped to its end, across as
/// many reads as it takes, so the masking never meets a secret's tail without its prefix (review
/// M-2, twice).
#[derive(Default)]
struct StderrTail {
    kept: Vec<u8>,
    /// The last byte dropped was inside a word: what comes before the next whitespace is its rest.
    in_dropped_word: bool,
}

impl StderrTail {
    /// Adds `chunk`. Past twice [`STDERR_KEPT`] the start goes, up to and including the first
    /// whitespace after the cut; with none, all of it goes and the word goes on being dropped.
    fn push(&mut self, mut chunk: &[u8]) {
        if self.in_dropped_word {
            match chunk.iter().position(u8::is_ascii_whitespace) {
                Some(at) => {
                    self.in_dropped_word = false;
                    chunk = &chunk[at + 1..];
                }
                None => return,
            }
        }
        let kept = &mut self.kept;
        kept.extend_from_slice(chunk);
        if kept.len() > 2 * STDERR_KEPT {
            let cut = kept.len() - STDERR_KEPT;
            match kept[cut..].iter().position(u8::is_ascii_whitespace) {
                Some(at) => drop(kept.drain(..=cut + at)),
                None => {
                    kept.clear();
                    self.in_dropped_word = true;
                }
            }
        }
    }
}

/// The error of an `sbx create` that failed with `status`: `sbx`'s stderr, trimmed, with values
/// that look like secrets masked as `run.log` masks them, then cut to its last [`STDERR_KEPT`]
/// bytes, so the error (and `run.log`, which gets it) names the cause (issue 556).
fn create_failed(sandbox: &str, status: &str, stderr: &[u8]) -> String {
    // Masked before it is cut, so a cut never leaves part of a secret the mask can't see (M-2).
    let text = crate::shared::runlog::redact(String::from_utf8_lossy(stderr).trim());
    let reason = if text.is_empty() {
        "no output from sbx on stderr".to_owned()
    } else if text.len() > STDERR_KEPT {
        let mut start = text.len() - STDERR_KEPT;
        while !text.is_char_boundary(start) {
            start += 1;
        }
        format!("...{}", text[start..].trim_start())
    } else {
        text
    };
    // The builder deleted, or `doctor` never run (milestone 6, section 4b): buildx's own words.
    let fix = if reason.contains(&format!("no builder \"{}\" found", super::BUILDER)) {
        "; run `sbxm doctor`, which creates sbxm's buildx builder"
    } else {
        ""
    };
    format!("`sbx create` failed for sandbox {sandbox} ({status}): {reason}{fix}")
}

/// `sbx`'s stderr, or its stdout when stderr is empty: S11 didn't check which one carries a
/// template command's error.
fn failure_reason(stdout: &[u8], stderr: &[u8]) -> String {
    let text = |bytes| String::from_utf8_lossy(bytes).trim().to_owned();
    let (stdout, stderr) = (text(stdout), text(stderr));
    if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        "no output from sbx".into()
    }
}

fn validate_args(dir: &Path) -> Vec<OsString> {
    vec!["kit".into(), "validate".into(), "--json".into(), dir.into()]
}

fn parse_validate(json: &str) -> Result<KitValidation> {
    parse_json(json, "sbx kit validate --json")
}

/// Where the notes about text that followed the JSON of an `sbx ... --json` output go: set once
/// by the program (`set_trailer_sink`) to its warning stream, so a note is written when it
/// happens, not when a command returns; the backend never prints them itself.
static TRAILER_SINK: std::sync::Mutex<Option<TrailerSink>> = std::sync::Mutex::new(None);

type TrailerSink = Box<dyn FnMut(&str) + Send>;

/// The longest part of a trailing line a note shows.
const TRAILER_SHOWN: usize = 200;

/// Sends each later note to `sink`, in place of the one before; with none set, a note is dropped.
pub fn set_trailer_sink(sink: impl FnMut(&str) + Send + 'static) {
    *TRAILER_SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(sink));
}

/// The first JSON value of `output` as a `T`, ignoring what follows it (G73: `sbx secret ls
/// --json` sometimes prints text after its JSON). Text that is not JSON at all is still an error.
/// A trailer that is not only whitespace is noted to the sink (`set_trailer_sink`).
fn parse_json<T: DeserializeOwned>(output: &str, command: &str) -> Result<T> {
    let (value, note) = parse_json_noting_trailer(output, command)?;
    if let (Some(note), Some(sink)) = (
        note,
        &mut *TRAILER_SINK.lock().unwrap_or_else(|e| e.into_inner()),
    ) {
        sink(&note);
    }
    Ok(value)
}

/// `parse_json` and the note about the trailer, if it has one. The note shows the first
/// non-empty trailing line, cut to `TRAILER_SHOWN` characters, unless that line looks like a
/// secret (`shared::runlog::redact` changes it): then the note leaves the text out.
fn parse_json_noting_trailer<T: DeserializeOwned>(
    output: &str,
    command: &str,
) -> Result<(T, Option<String>)> {
    let mut stream = serde_json::Deserializer::from_str(output).into_iter::<T>();
    let value = match stream.next() {
        Some(value) => value,
        None => serde_json::from_str::<T>(output),
    }
    .with_context(|| format!("unexpected `{command}` output"))?;
    let trailer = &output[stream.byte_offset()..];
    let note = trailer
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| {
            let shown = if crate::shared::runlog::redact(line) != line {
                "the text is not shown: it looks like a secret".to_owned()
            } else {
                line.chars().take(TRAILER_SHOWN).collect()
            };
            format!("`{command}` printed text after its JSON, ignored: {shown}")
        });
    Ok((value, note))
}

const SBX_MISSING: &str = "cannot run `sbx`; is Docker Sandboxes installed and on PATH?";

fn exec_args(sandbox: &str, spec: &ExecSpec) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["exec".into()];
    if let Some(dir) = &spec.workdir {
        args.extend(["-w".into(), dir.into()]);
    }
    args.push(sandbox.into());
    args.extend(spec.argv.iter().map(OsString::from));
    args
}

fn skills_args() -> [&'static str; 3] {
    ["skills", "ls", "--json"]
}

fn stop_args(name: &str) -> [&str; 2] {
    ["stop", name]
}

fn remove_args(name: &str) -> [&str; 3] {
    ["rm", "-f", name]
}

/// `--name` only: `sbx run` would otherwise create a sandbox without sbxm's config.
fn attach_args(name: &str) -> [&str; 3] {
    ["run", "--name", name]
}

fn secret_ls_args() -> [&'static str; 3] {
    ["secret", "ls", "--json"]
}

/// Names of global service secrets. Sandbox-scoped secrets and host env vars
/// `sbx` hasn't imported don't reach a new sandbox, so they don't count
/// (decision 58). The masked values are never read.
fn parse_secret_ls(json: &str) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct SecretLs {
        secrets: Vec<Secret>,
    }
    #[derive(Deserialize)]
    struct Secret {
        scope: String,
        #[serde(rename = "type")]
        kind: String,
        name: String,
    }
    let ls: SecretLs = parse_json(json, "sbx secret ls --json")?;
    Ok(ls
        .secrets
        .into_iter()
        .filter(|s| s.scope == "global" && s.kind == "service")
        .map(|s| s.name)
        .collect())
}

fn version_args() -> [&'static str; 2] {
    ["version", "--json"]
}

/// The client version; the server part is left to `sbx ls` (daemon check).
fn parse_version(json: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Version {
        client: Client,
    }
    #[derive(Deserialize)]
    struct Client {
        version: String,
    }
    let version: Version = parse_json(json, "sbx version --json")?;
    let client = version.client.version;
    Ok(client.strip_prefix('v').unwrap_or(&client).to_owned())
}

fn template_save_args<'a>(sandbox: &'a str, tag: &'a str) -> [&'a str; 4] {
    ["template", "save", sandbox, tag]
}

fn template_ls_args() -> [&'static str; 3] {
    ["template", "ls", "--json"]
}

fn template_rm_args(tag: &str) -> Result<[&str; 4]> {
    check_template_tag(tag)?;
    Ok(["template", "rm", "--force", tag])
}

fn policy_ls_args(sandbox: &str) -> [&str; 4] {
    ["policy", "ls", sandbox, "--json"]
}

/// The network rules of `sbx policy ls --json`; filesystem rules are left out.
fn parse_policy_ls(json: &str) -> Result<Vec<NetworkRule>> {
    #[derive(Deserialize)]
    struct Ls {
        rules: Vec<Rule>,
    }
    #[derive(Deserialize)]
    struct Rule {
        name: String,
        scope: String,
        resource_type: String,
        decision: String,
        #[serde(default)]
        resources: Vec<String>,
    }
    let ls: Ls = parse_json(json, "sbx policy ls --json")?;
    ls.rules
        .into_iter()
        .filter(|rule| rule.resource_type == "network")
        .map(|rule| {
            let allow = match rule.decision.as_str() {
                "allow" => true,
                "deny" => false,
                other => bail!(
                    "unexpected decision '{other}' of network rule '{}' in `sbx policy ls --json`",
                    rule.name
                ),
            };
            Ok(NetworkRule {
                name: rule.name,
                scope: rule.scope,
                allow,
                resources: rule.resources,
            })
        })
        .collect()
}

fn cloud_policy_ls_args(sandbox: &str) -> [&str; 4] {
    ["policy", "ls", sandbox, "--json"]
}

fn cloud_account_policy_ls_args() -> [&'static str; 3] {
    ["policy", "ls", "--json"]
}

/// The `mode` of `sbx --cloud policy ls --json` (`sbx-cloud-policy-ls-global.json`, 0.55.2).
fn parse_cloud_policy_mode(json: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Ls {
        mode: String,
    }
    let ls: Ls = parse_json(json, "sbx --cloud policy ls --json")?;
    Ok(ls.mode)
}

fn cloud_policy_deny_args<'a>(sandbox: &'a str, host: &'a str) -> [&'a str; 6] {
    ["policy", "deny", "network", "--sandbox", sandbox, host]
}

/// The `allow_networks` of `sbx --cloud policy ls <sandbox> --json` (`sbx-cloud-policy-ls.json`,
/// the 0.55.2 shape, re-checked on 0.55.2, #769; 0.46's `allowNetworks` is gone); a missing or
/// mistyped field is an error, so the strict check fails closed.
fn parse_cloud_policy_ls(json: &str) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Ls {
        allow_networks: Vec<String>,
    }
    let ls: Ls = parse_json(json, "sbx --cloud policy ls --json")?;
    Ok(ls.allow_networks)
}

/// A bare array on 0.55.2 (S19 part 2).
fn parse_template_ls(json: &str) -> Result<Vec<TemplateImage>> {
    parse_json(json, "sbx template ls --json")
}

/// `sbx ls --json` (local or `--cloud`) is a bare array on 0.55.2 (S19 part 2).
fn parse_ls(json: &str) -> Result<Vec<SandboxInfo>> {
    parse_json(json, "sbx ls --json")
}

fn parse_ls_detailed(json: &str) -> Result<Vec<SandboxDetail>> {
    parse_json(json, "sbx ls --json")
}

/// A local create mounts the workspace and names the skills store; a cloud create has neither (S14
/// Q1; `--skills` is refused with `--cloud`, `sbx-cloud-create-skills-refused.txt`, re-checked on
/// 0.55.2, #769) and no template (decision 254), and always a TTL, deleting the sandbox when it
/// runs out (decisions 259, 263).
fn create_args(spec: &CreateSpec, location: Location) -> Result<Vec<OsString>> {
    let mut args: Vec<OsString> = vec![
        "create".into(),
        "--name".into(),
        spec.name.clone().into(),
        "--cpus".into(),
        spec.cpus.to_string().into(),
        "-m".into(),
        spec.memory.clone().into(),
    ];
    match (location, &spec.workspace) {
        (Location::Local, Some(_)) => {
            args.extend(["--skills".into(), spec.skills.as_arg().into()]);
        }
        (Location::Local, None) => bail!("a local sandbox needs a workspace to mount"),
        (Location::Cloud, Some(ws)) => bail!(
            "a cloud sandbox has no workspace; {} can't be mounted in {}",
            ws.display(),
            spec.name
        ),
        (Location::Cloud, None) if spec.template.is_some() => {
            bail!("cloud sandboxes aren't created from templates (decision 254)")
        }
        (Location::Cloud, None) => {}
    }
    match (location, spec.ttl) {
        (Location::Cloud, Some(ttl)) => args.extend([
            "--ttl".into(),
            super::ttl_arg(ttl).into(),
            "--on-timeout".into(),
            "delete".into(),
        ]),
        (Location::Cloud, None) => bail!("a cloud sandbox needs a TTL (decision 259)"),
        (Location::Local, Some(_)) => bail!("a local sandbox takes no TTL"),
        (Location::Local, None) => {}
    }
    // An unattended create must fail at once on a new `sbx` prompt, not wait on it (decision 342).
    args.push("--no-input".into());
    if let Some(tag) = &spec.template {
        args.extend(["-t".into(), tag.into(), "--pull".into(), "never".into()]);
    }
    for kit in &spec.kits {
        args.push("--kit".into());
        args.push(kit.into());
    }
    if location == Location::Local && !spec.allow_network.is_empty() {
        bail!(
            "a local create takes no --allow-network: a local sandbox reads its allows from its kit \
             (milestone 6, section 4)"
        );
    }
    // One flag per host and port, so `example.org` and `example.org:443` are one.
    let mut allows: Vec<String> = Vec::new();
    for host in &spec.allow_network {
        let host = if host.contains(':') {
            host.clone()
        } else {
            format!("{host}:443")
        };
        if !allows.contains(&host) {
            allows.push(host);
        }
    }
    for host in allows {
        args.extend(["--allow-network".into(), host.into()]);
    }
    for host in &spec.deny_network {
        args.extend(["--deny-network".into(), host.into()]);
    }
    args.push(spec.agent.clone().into());
    args.extend(spec.workspace.clone().map(OsString::from));
    Ok(args)
}

/// `sbx cp <host file> <sandbox>:<path>`; `cp` takes the sandbox's name as well as its id (P2).
fn copy_in_args(sandbox: &str, host: &Path, path: &str) -> [OsString; 3] {
    ["cp".into(), host.into(), format!("{sandbox}:{path}").into()]
}

/// `sbx cp <sandbox>:<path> <host file>`.
fn copy_out_args(sandbox: &str, path: &str, host: &Path) -> [OsString; 3] {
    ["cp".into(), format!("{sandbox}:{path}").into(), host.into()]
}

/// A copy out that failed because the path isn't there (`sbx-cloud-cp-not-found.txt`) is
/// [`CopyOut::Missing`], as is a symlink, which `sbx` 0.55.2 answers the same way
/// (`sbx-cloud-cp-symlink-refused.txt`); any other failure is an error.
fn copy_out_result(success: bool, stdout: &[u8], stderr: &[u8]) -> Result<CopyOut> {
    if success {
        return Ok(CopyOut::Copied);
    }
    let reason = failure_reason(stdout, stderr);
    let missing = reason
        .lines()
        .any(|l| l.starts_with("error: path ") && l.ends_with(" not found"));
    if missing {
        return Ok(CopyOut::Missing);
    }
    bail!("`sbx cp` failed: {reason}")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn exec_spec(workdir: Option<&str>) -> ExecSpec {
        ExecSpec {
            workdir: workdir.map(PathBuf::from),
            argv: vec!["echo".into(), "hi".into()],
            stdin: Stdin::Closed,
        }
    }

    #[test]
    fn exec_args_match_sbx_cli() {
        assert_eq!(
            exec_args("sb", &exec_spec(None)),
            ["exec", "sb", "echo", "hi"].map(OsString::from)
        );
        assert_eq!(
            exec_args("sb", &exec_spec(Some("/work"))),
            ["exec", "-w", "/work", "sb", "echo", "hi"].map(OsString::from)
        );
    }

    #[test]
    fn skills_args_match_sbx_cli() {
        assert_eq!(skills_args(), ["skills", "ls", "--json"]);
    }

    #[test]
    fn create_args_match_sbx_cli() {
        let spec = CreateSpec {
            name: "sbxm-demo-claude".into(),
            agent: "claude".into(),
            workspace: Some(PathBuf::from("/work/demo")),
            cpus: 4,
            memory: "8g".into(),
            skills: crate::backend::SkillsStore::Off,
            kits: vec![PathBuf::from("/k/common")],
            template: None,
            deny_network: Vec::new(),
            allow_network: Vec::new(),
            ttl: None,
        };

        assert_eq!(
            create_args(&spec, Location::Local).unwrap(),
            [
                "create",
                "--name",
                "sbxm-demo-claude",
                "--cpus",
                "4",
                "-m",
                "8g",
                "--skills",
                "off",
                "--no-input",
                "--kit",
                "/k/common",
                "claude",
                "/work/demo"
            ]
            .map(std::ffi::OsString::from)
        );
    }
}

#[cfg(test)]
mod ls_tests {
    use super::*;

    /// `sbx ls --json` is a bare array on 0.55.2 (S19 part 2). The entry fields are from a 0.43.0
    /// capture: a local entry can't be captured on 0.55.2 on this PC (decision 344), so the
    /// second PC's checks confirm them (milestone 6, §6).
    const SBX_LS: &str = include_str!("fixtures/sbx-ls.json");

    #[test]
    fn parses_sbx_ls_json() {
        assert_eq!(
            parse_ls(SBX_LS).unwrap(),
            vec![
                SandboxInfo {
                    name: "spike-s6-codex".into(),
                    agent: "codex".into(),
                    status: "stopped".into(),
                },
                SandboxInfo {
                    name: "sbxm-demo-claude".into(),
                    agent: "claude".into(),
                    status: "running".into(),
                },
            ]
        );
    }
}

#[cfg(test)]
mod stop_tests {
    use super::*;

    #[test]
    fn stop_args_match_sbx_cli() {
        assert_eq!(stop_args("sbxm-demo-claude"), ["stop", "sbxm-demo-claude"]);
    }

    #[test]
    fn attach_args_match_sbx_cli() {
        assert_eq!(
            attach_args("sbxm-demo-claude"),
            ["run", "--name", "sbxm-demo-claude"]
        );
    }

    #[test]
    fn remove_args_match_sbx_cli() {
        assert_eq!(
            remove_args("sbxm-demo-claude"),
            ["rm", "-f", "sbxm-demo-claude"]
        );
    }
}

#[cfg(test)]
mod builder_tests {
    use super::*;
    use std::ffi::OsStr;

    fn builder(command: &Command) -> Option<&OsStr> {
        command
            .get_envs()
            .find(|(name, _)| *name == "BUILDX_BUILDER")
            .and_then(|(_, value)| value)
    }

    /// P4: every `sbx` call names sbxm's own buildx builder, which only kit builds read
    /// (decision 355); the version call is one of them.
    #[test]
    fn every_sbx_call_local_and_cloud_names_sbxms_builder() {
        for backend in [SbxBackend::LOCAL, SbxBackend::CLOUD] {
            assert_eq!(builder(&backend.command()), Some(OsStr::new("sbxm")));
            assert_eq!(
                builder(&backend.version_command()),
                Some(OsStr::new("sbxm"))
            );
        }
        assert_eq!(crate::backend::BUILDER, "sbxm");
    }
}

#[cfg(test)]
mod validate_tests {
    use super::*;

    // Captured from `sbx kit validate --json` (v0.43.0).
    const VALID: &str = include_str!("fixtures/kit-validate-valid.json");
    const INVALID: &str = include_str!("fixtures/kit-validate-invalid.json");

    #[test]
    fn parses_valid_result() {
        let result = parse_validate(VALID).unwrap();
        assert!(result.valid);
        assert_eq!(result.error, None);
    }

    #[test]
    fn parses_invalid_result_with_error() {
        let result = parse_validate(INVALID).unwrap();
        assert!(!result.valid);
        assert!(result.error.unwrap().starts_with("manifest: invalid name"));
    }

    #[test]
    fn validate_args_match_sbx_cli() {
        assert_eq!(
            validate_args(Path::new("/k/common")),
            ["kit", "validate", "--json", "/k/common"].map(std::ffi::OsString::from)
        );
    }
}

#[cfg(test)]
mod secret_tests {
    use std::path::PathBuf;

    use super::*;

    /// Reconstructed (decision 58): field names and the global `anthropic`
    /// entry match `sbx secret ls --json` (v0.43.0) read with values redacted;
    /// the sandbox-scoped `github` entry is made up in the same shape.
    const SECRET_LS: &str = include_str!("fixtures/sbx-secret-ls.json");

    #[test]
    fn keeps_only_global_service_secrets() {
        assert_eq!(parse_secret_ls(SECRET_LS).unwrap(), ["anthropic"]);
    }

    /// Reconstructed from spike S9's record of `sbx secret ls --json` on sbx v0.46.0 (the shape
    /// `{scope, targets[], env, placeholder, secret?}`; a `--command` secret has no `secret`):
    /// a global `--value` secret and one scoped to a sandbox, with the S9 fake values.
    const SECRET_LS_CUSTOM: &str = include_str!("fixtures/sbx-secret-ls-custom.json");

    #[test]
    fn secret_ls_json_is_unchanged_without_a_trailer() {
        let (names, note) =
            parse_json_noting_trailer::<serde_json::Value>(SECRET_LS, "sbx secret ls --json")
                .unwrap();
        assert!(names.is_object());
        assert_eq!(note, None);
        // Whitespace after the JSON is not a trailer.
        let padded = format!("{SECRET_LS}\n\n  \n");
        let (_, note) =
            parse_json_noting_trailer::<serde_json::Value>(&padded, "sbx secret ls --json")
                .unwrap();
        assert_eq!(note, None);
    }

    #[test]
    fn a_trailing_line_is_ignored_and_noted_once() {
        let text = format!("{SECRET_LS}\n\nsbx: update available\nsecond line\n");
        assert_eq!(
            parse_scoped_secrets(&text, "sbxm-nobody").unwrap(),
            Vec::<String>::new()
        );
        let (_, note) =
            parse_json_noting_trailer::<serde_json::Value>(&text, "sbx secret ls --json").unwrap();
        let note = note.unwrap();
        assert!(note.contains("sbx: update available"), "{note}");
        assert!(!note.contains("second line"), "{note}");
    }

    #[test]
    fn a_note_reaches_the_sink_when_it_happens() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_by_sink = std::sync::Arc::clone(&seen);
        set_trailer_sink(move |note| seen_by_sink.lock().unwrap().push(note.to_owned()));
        let text = format!("{SECRET_LS}\nsbx: sink test line\n");
        parse_scoped_secrets(&text, "sbxm-nobody").unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen.iter()
                .filter(|n| n.contains("sbx: sink test line"))
                .count(),
            1
        );
    }

    #[test]
    fn a_secret_shaped_trailer_is_noted_without_its_text() {
        let text = format!("{SECRET_LS}\nsk-abcdefghijklmnopqrstuvwx\n");
        let (_, note) =
            parse_json_noting_trailer::<serde_json::Value>(&text, "sbx secret ls --json").unwrap();
        let note = note.unwrap();
        assert!(!note.contains("sk-"), "{note}");
        assert!(note.contains("printed text after its JSON"), "{note}");
    }

    #[test]
    fn a_long_trailer_is_cut() {
        let text = format!("{SECRET_LS}\n{}\n", "Z".repeat(500));
        let (_, note) =
            parse_json_noting_trailer::<serde_json::Value>(&text, "sbx secret ls --json").unwrap();
        assert!(note.unwrap().matches('Z').count() == TRAILER_SHOWN);
    }

    #[test]
    fn text_that_is_not_json_is_still_an_error() {
        for text in ["not json at all", "", "  \n"] {
            let err = parse_json::<serde_json::Value>(text, "sbx secret ls --json").unwrap_err();
            assert!(
                format!("{err:#}").contains("unexpected `sbx secret ls --json` output"),
                "{err:#}"
            );
        }
        // Text before the JSON is not ignored.
        assert!(parse_json::<serde_json::Value>("hi\n{}", "sbx ls --json").is_err());
    }

    #[test]
    fn parses_custom_secrets_and_their_scope() {
        let all = parse_custom_secrets(SECRET_LS_CUSTOM).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(
            all[0],
            CustomSecret {
                scope: "global".into(),
                targets: vec!["httpbin.org".into()],
                env: "JEV_API_KEY".into(),
                placeholder: "sbx-cs-FAKE-PLACEHOLDER-ONE".into(),
            }
        );
        assert!(all[0].is_global());
        assert!(!all[1].is_global());
        assert_eq!(all[1].placeholder, "sbxm-jev-two");
        // The older listing has no custom secrets at all.
        assert_eq!(parse_custom_secrets(SECRET_LS).unwrap(), []);
    }

    #[test]
    fn set_custom_args_match_sbx_cli() {
        let mut spec = CustomSecretSpec {
            sandbox: "sbxm-run-x-jev-0".into(),
            host: "api.typesafe.ai".into(),
            env: "JEV_API_KEY".into(),
            placeholder: "sbxm-jev-x-0".into(),
            source: SecretSource::Command(PathBuf::from("/opt/jev-token")),
        };
        assert_eq!(
            set_custom_args(&spec),
            [
                "secret",
                "set-custom",
                "--sandbox",
                "sbxm-run-x-jev-0",
                "--host",
                "api.typesafe.ai",
                "--env",
                "JEV_API_KEY",
                "--placeholder",
                "sbxm-jev-x-0",
                "--command",
                "/opt/jev-token"
            ]
        );
        spec.source = SecretSource::Ref("op://vault/jev/token".into());
        let args = set_custom_args(&spec);
        assert_eq!(args[10..], ["--ref", "op://vault/jev/token"]);
        assert!(!args.iter().any(|a| a == "--value"));
    }

    #[test]
    fn remove_custom_args_name_the_placeholder_and_never_all() {
        assert_eq!(
            remove_custom_args("sbxm-jev-x-0", "sbxm-run-x-jev-0"),
            [
                "secret",
                "rm",
                "--placeholder",
                "sbxm-jev-x-0",
                "--sandbox",
                "sbxm-run-x-jev-0",
                "-f"
            ]
        );
    }

    #[test]
    fn an_already_removed_custom_secret_counts_as_removed() {
        assert!(custom_secret_absent(
            b"",
            b"ERROR: no custom secret found for placeholder \"sbxm-jev-x-0\""
        ));
        assert!(!custom_secret_absent(b"", b"ERROR: daemon not running"));
    }

    #[test]
    fn secret_ls_args_match_sbx_cli() {
        assert_eq!(secret_ls_args(), ["secret", "ls", "--json"]);
    }

    /// Captured from `sbx version --json`, sbx v0.43.0.
    /// Captured from `sbx version --json` (v0.55.2, 2026-12-09).
    const VERSION: &str = include_str!("fixtures/sbx-version.json");

    #[test]
    fn parses_the_client_version() {
        assert_eq!(parse_version(VERSION).unwrap(), "0.55.2");
    }

    #[test]
    fn version_args_match_sbx_cli() {
        assert_eq!(version_args(), ["version", "--json"]);
    }
}

#[cfg(test)]
mod template_tests {
    use std::path::PathBuf;

    use super::*;
    use crate::backend::TemplateImage;

    /// Captured from `sbx template ls --json` (v0.55.2, 2026-12-09): a bare array; an assembled
    /// kit image has a `flavor`, a kit source image has none (S19 part 2).
    const TEMPLATE_LS: &str = include_str!("fixtures/sbx-template-ls.json");

    #[test]
    fn create_args_from_a_template_pin_it_and_never_pull() {
        let spec = CreateSpec {
            name: "sbxm-demo-claude".into(),
            agent: "claude".into(),
            workspace: Some(PathBuf::from("/work/demo")),
            cpus: 4,
            memory: "8g".into(),
            skills: crate::backend::SkillsStore::ReadOnly,
            kits: vec![PathBuf::from("/k/common")],
            template: Some("sbxm-dev-claude:2a9974ee6210-20261015t2210".into()),
            deny_network: Vec::new(),
            allow_network: Vec::new(),
            ttl: None,
        };

        assert_eq!(
            create_args(&spec, Location::Local).unwrap(),
            [
                "create",
                "--name",
                "sbxm-demo-claude",
                "--cpus",
                "4",
                "-m",
                "8g",
                "--skills",
                "readonly",
                "--no-input",
                "-t",
                "sbxm-dev-claude:2a9974ee6210-20261015t2210",
                "--pull",
                "never",
                "--kit",
                "/k/common",
                "claude",
                "/work/demo"
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn template_save_args_match_sbx_cli() {
        assert_eq!(
            template_save_args(
                "sbxm-template-dev-claude",
                "sbxm-dev-claude:abc-20261016t1200"
            ),
            [
                "template",
                "save",
                "sbxm-template-dev-claude",
                "sbxm-dev-claude:abc-20261016t1200"
            ]
        );
    }

    #[test]
    fn template_ls_args_match_sbx_cli() {
        assert_eq!(template_ls_args(), ["template", "ls", "--json"]);
    }

    #[test]
    fn template_rm_args_force_the_removal_of_an_sbxm_tag() {
        assert_eq!(
            template_rm_args("sbxm-dev-claude:abc-20261016t1200").unwrap(),
            [
                "template",
                "rm",
                "--force",
                "sbxm-dev-claude:abc-20261016t1200"
            ]
        );
    }

    #[test]
    fn template_rm_refuses_anything_but_an_sbxm_tag() {
        for tag in [
            "docker.io/docker/sandbox-templates:claude-code-docker",
            "claude-code-docker",
            "docker.io/library/sbxm-dev-claude:abc",
            "sbxm-dev-claude",
            "sbxm-dev-claude:",
            "other:abc",
            "sbxm-:abc",
            "sbxm-dev-claude:abc --all",
        ] {
            let err = template_rm_args(tag).unwrap_err();
            let message = format!("{err:#}");
            assert!(
                message.contains(&format!("refusing to remove template '{tag}'")),
                "{message}"
            );
        }
    }

    #[test]
    fn parses_sbx_template_ls_json() {
        let images = parse_template_ls(TEMPLATE_LS).unwrap();

        assert_eq!(images.len(), 5);
        assert_eq!(
            images[1],
            TemplateImage {
                id: "sha256:94e4281c9037b467161ffb81238fe0fb4b9b3dd1c963b128994682d0f07555f4"
                    .into(),
                repository: "docker.io/library/sbx-kit-src".into(),
                tag: "kit-002c4b30b674".into(),
                created_at: "2026-12-08T15:55:05Z".into(),
                size: 7796,
            }
        );
        assert_eq!(images[0].size, 365_642_227);
    }

    #[test]
    fn the_0_46_template_ls_wrapper_is_refused() {
        let err = parse_template_ls(r#"{"images": []}"#).unwrap_err();
        assert!(
            format!("{err:#}").contains("unexpected `sbx template ls --json` output"),
            "{err:#}"
        );
    }

    #[test]
    fn a_failed_create_names_what_sbx_said_on_stderr() {
        let error = create_failed(
            "sbxm-task-x-claude",
            "exit status: 1",
            b"\nERROR: name too long\n  ",
        );
        assert_eq!(
            error,
            "`sbx create` failed for sandbox sbxm-task-x-claude (exit status: 1): ERROR: name too long"
        );
        let silent = create_failed("s", "exit status: 1", b" \n");
        assert!(silent.ends_with("no output from sbx on stderr"), "{silent}");
    }

    /// `sbx --cloud create` with `BUILDX_BUILDER=sbxm` and no such builder (`sbx` 0.55.2,
    /// milestone 6 slice 4, paths neutralized): sbxm points to `doctor`, which creates it
    /// (milestone 6, section 4b).
    #[test]
    fn a_create_without_sbxms_builder_says_to_run_doctor() {
        const NO_BUILDER: &str = include_str!("fixtures/sbx-cloud-create-no-builder.txt");

        let error = create_failed("s", "exit status: 1", NO_BUILDER.as_bytes());

        assert!(error.contains("no builder \"sbxm\" found"), "{error}");
        assert!(
            error.ends_with("; run `sbxm doctor`, which creates sbxm's buildx builder"),
            "{error}"
        );
        let other = create_failed("s", "exit status: 1", b"ERROR: name too long");
        assert!(!other.contains("sbxm doctor"), "{other}");
    }

    #[test]
    fn a_failed_creates_stderr_is_masked_and_cut_to_its_end() {
        let secret = format!("token sk-{} rejected", "a".repeat(30));
        let error = create_failed("s", "exit status: 1", secret.as_bytes());
        assert!(!error.contains("sk-aaaa"), "{error}");
        assert!(error.contains("[redacted]"), "{error}");

        let long = format!("{}THE END", "x".repeat(3 * STDERR_KEPT));
        let error = create_failed("s", "exit status: 1", long.as_bytes());
        assert!(error.ends_with("THE END"), "{error}");
        assert!(error.len() < STDERR_KEPT + 100, "{}", error.len());
    }

    /// Whether `text` has a run of 16 `a`s: a fragment of the dummy token the redactor no longer
    /// sees as one.
    fn token_fragment(text: &str) -> bool {
        text.contains(&"a".repeat(16))
    }

    fn dummy_token() -> String {
        format!("sk-{}", "a".repeat(30))
    }

    #[test]
    fn a_token_across_the_final_cut_leaves_no_fragment() {
        let stderr = format!("{}\n{}", dummy_token(), "x".repeat(STDERR_KEPT - 20));
        let error = create_failed("s", "exit status: 1", stderr.as_bytes());
        assert!(!token_fragment(&error), "{error}");
        assert!(error.ends_with("xxxx"), "{error}");
    }

    #[test]
    fn a_token_across_the_rolling_cut_leaves_no_fragment() {
        let mut kept = StderrTail::default();
        // The token starts at STDERR_KEPT + 500; the second chunk makes the buffer evict
        // everything before STDERR_KEPT + 510, inside the token.
        let first = format!("{} {}\n", "x".repeat(STDERR_KEPT + 499), dummy_token());
        kept.push(first.as_bytes());
        kept.push("z".repeat(STDERR_KEPT - 25).as_bytes());
        assert!(kept.kept.len() <= 2 * STDERR_KEPT, "{}", kept.kept.len());
        let error = create_failed("s", "exit status: 1", &kept.kept);
        assert!(!token_fragment(&error), "{error}");
        assert!(error.ends_with("zzzz"), "{error}");
    }

    /// Review M-2 (repeat): `chunks`, read one by one, as the error shows them.
    fn error_after_reads(chunks: &[Vec<u8>]) -> (String, usize) {
        let mut kept = StderrTail::default();
        let mut most = 0;
        for chunk in chunks {
            kept.push(chunk);
            most = most.max(kept.kept.len());
        }
        (create_failed("s", "exit status: 1", &kept.kept), most)
    }

    #[test]
    fn a_token_cleared_whole_leaves_no_tail_from_the_next_read() {
        let mut first = b"sk-".to_vec();
        first.extend(b"a".repeat(4093));
        let mut second = b"a".repeat(907);
        second.extend(b"\nERROR synthetic create failed\n");
        let (error, _) = error_after_reads(&[first, second]);
        assert!(!token_fragment(&error), "{error}");
        assert!(error.ends_with("ERROR synthetic create failed"), "{error}");
    }

    #[test]
    fn a_token_continued_over_many_reads_leaves_no_tail() {
        let mut chunks = vec![[b"sk-".to_vec(), b"a".repeat(4093)].concat()];
        for _ in 0..5 {
            chunks.push(b"a".repeat(4096));
        }
        chunks.push(b"a".repeat(100));
        chunks.push(b"aaa\tERROR after a long token\n".to_vec());
        let (error, most) = error_after_reads(&chunks);
        assert!(!token_fragment(&error), "{error}");
        assert!(error.ends_with("ERROR after a long token"), "{error}");
        assert!(most <= 2 * STDERR_KEPT + 4096, "{most}");
    }

    #[test]
    fn a_token_cut_while_its_separator_is_still_to_come_leaves_no_tail() {
        // The eviction cut lands inside a token whose whitespace comes in a later read.
        let first = format!("{} sk-{}", "x".repeat(STDERR_KEPT), "a".repeat(30));
        let second = format!("{}\nERROR tail\n", "a".repeat(STDERR_KEPT));
        let (error, _) = error_after_reads(&[first.into_bytes(), second.into_bytes()]);
        assert!(!token_fragment(&error), "{error}");
        assert!(error.ends_with("ERROR tail"), "{error}");
    }

    #[test]
    fn ordinary_stderr_survives_the_rolling_buffer() {
        let mut kept = StderrTail::default();
        for i in 0..1000 {
            kept.push(format!("line {i}\n").as_bytes());
        }
        assert!(kept.kept.len() <= 2 * STDERR_KEPT, "{}", kept.kept.len());
        let error = create_failed("s", "exit status: 1", &kept.kept);
        assert!(error.ends_with("line 999"), "{error}");
    }

    #[test]
    fn a_failure_reason_falls_back_to_stdout_when_stderr_is_empty() {
        assert_eq!(failure_reason(b"on stdout\n", b" \n"), "on stdout");
        assert_eq!(failure_reason(b"on stdout", b"on stderr\n"), "on stderr");
        assert_eq!(failure_reason(b"", b""), "no output from sbx");
    }

    #[test]
    fn a_saved_template_is_named_as_it_was_saved() {
        let images = parse_template_ls(TEMPLATE_LS).unwrap();

        assert_eq!(images[1].reference(), "sbx-kit-src:kit-002c4b30b674");
        let other = parse_template_ls(
            r#"[{"id": "i", "repository": "docker.io/docker/sandbox-templates",
                "tag": "claude-code-docker", "created_at": "c", "size": 1}]"#,
        )
        .unwrap();
        assert_eq!(
            other[0].reference(),
            "docker.io/docker/sandbox-templates:claude-code-docker"
        );
    }
}

// Milestone 3 slice 6: a strict `codex` sandbox's deny rules and the check of its kit rule
// (decision 221).
#[cfg(test)]
mod policy_tests {
    use std::path::PathBuf;

    use super::*;
    use crate::backend::NetworkRule;

    /// Captured from `sbx policy ls <sandbox> --json` (v0.46.0, 2026-10-19) for a `codex` sandbox
    /// created with `--deny-network github.com --deny-network registry.npmjs.org`.
    const POLICY_LS: &str = include_str!("fixtures/sbx-policy-ls.json");

    #[test]
    fn create_args_deny_each_host_before_the_agent() {
        let spec = CreateSpec {
            name: "sbxm-demo-codex".into(),
            agent: "codex".into(),
            workspace: Some(PathBuf::from("/work/demo")),
            cpus: 4,
            memory: "8g".into(),
            skills: crate::backend::SkillsStore::ReadOnly,
            kits: vec![PathBuf::from("/k/common")],
            template: None,
            deny_network: vec!["github.com".into(), "registry.npmjs.org".into()],
            allow_network: Vec::new(),
            ttl: None,
        };

        let args = create_args(&spec, Location::Local).unwrap();

        assert_eq!(
            args[args.len() - 8..],
            [
                "--kit",
                "/k/common",
                "--deny-network",
                "github.com",
                "--deny-network",
                "registry.npmjs.org",
                "codex",
                "/work/demo"
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn policy_ls_args_match_sbx_cli() {
        assert_eq!(
            policy_ls_args("sbxm-demo-codex"),
            ["policy", "ls", "sbxm-demo-codex", "--json"]
        );
    }

    #[test]
    fn policy_ls_keeps_the_network_rules_only() {
        let rules = parse_policy_ls(POLICY_LS).unwrap();

        assert_eq!(rules.len(), 3, "{rules:?}");
        assert_eq!(
            rules[0],
            NetworkRule {
                name: "kit:sbxm-fixture-policy-codex".into(),
                scope: "sandbox:sbxm-fixture-policy-codex".into(),
                allow: true,
                resources: [
                    "api.openai.com:443",
                    "openai.com:443",
                    "auth.openai.com:443",
                    "chatgpt.com:443",
                    "files.openai.com:443",
                    "registry.npmjs.org:443",
                    "releases.openai.com:443",
                    "api.github.com:443",
                    "github.com:443",
                    "release-assets.githubusercontent.com:443",
                    "codeload.github.com:443",
                    "archive.ubuntu.com:80",
                    "security.ubuntu.com:80",
                    "ports.ubuntu.com:80",
                    "download.docker.com:443",
                ]
                .map(String::from)
                .to_vec(),
            }
        );
        assert!(!rules[1].allow);
        assert_eq!(rules[1].resources, ["github.com"]);
        assert_eq!(rules[2].resources, ["registry.npmjs.org"]);
    }

    #[test]
    fn a_rule_with_an_unknown_decision_is_an_error() {
        let json = POLICY_LS.replacen("\"decision\": \"deny\"", "\"decision\": \"ask\"", 1);

        let err = parse_policy_ls(&json).unwrap_err();

        assert!(format!("{err:#}").contains("ask"), "{err:#}");
    }
}

// Issue #266, decision 323: a strict `pi` sandbox's rules, as `sbx` 0.46.0 reports them.
#[cfg(test)]
mod pi_policy_tests {
    use super::*;

    /// Captured from `sbx policy ls <sandbox> --json` (v0.46.0, 2026-11-13) for a `pi` sandbox
    /// created with `--deny-network registry.npmjs.org --deny-network platform.claude.com:443`.
    const POLICY_LS_PI: &str = include_str!("fixtures/sbx-policy-ls-pi.json");

    #[test]
    fn the_pi_kit_rule_keeps_platform_claude_com_with_its_port() {
        let rules = parse_policy_ls(POLICY_LS_PI).unwrap();

        assert_eq!(rules.len(), 3, "{rules:?}");
        assert_eq!(rules[0].name, "kit:sbxm-spike266b-pi");
        assert_eq!(rules[0].scope, "sandbox:sbxm-spike266b-pi");
        assert!(rules[0].allow);
        assert_eq!(
            rules[0].resources,
            [
                "api.anthropic.com",
                "registry.npmjs.org",
                "platform.claude.com:443"
            ]
        );
        assert!(!rules[1].allow);
        assert_eq!(rules[1].resources, ["registry.npmjs.org"]);
        assert!(!rules[2].allow);
        assert_eq!(rules[2].resources, ["platform.claude.com:443"]);
    }
}

// Milestone 4 slice 1 (P3 (a), decision 262(c)): the cloud instance's command lines, on the output
// P2's capture run saved (`sdlc/spikes/m4-p2-capture.md`, sbx v0.46.0).
#[cfg(test)]
mod cloud_tests {
    use std::path::PathBuf;

    use super::*;
    use crate::backend::{CopyOut, Location, SkillsStore};

    const CLOUD_LS: &str = include_str!("fixtures/sbx-cloud-ls.json");
    const CLOUD_LS_EMPTY: &str = include_str!("fixtures/sbx-cloud-ls-empty.json");
    const CLOUD_LS_STOPPED: &str = include_str!("fixtures/sbx-cloud-ls-stopped.json");
    const CP_NOT_FOUND: &str = include_str!("fixtures/sbx-cloud-cp-not-found.txt");
    const CP_SYMLINK: &str = include_str!("fixtures/sbx-cloud-cp-symlink-refused.txt");

    fn args(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn spec(workspace: Option<&str>) -> CreateSpec {
        CreateSpec {
            name: "sbxm-task-x-claude".into(),
            agent: "claude".into(),
            workspace: workspace.map(PathBuf::from),
            cpus: 2,
            memory: "4g".into(),
            skills: SkillsStore::ReadOnly,
            kits: vec![
                PathBuf::from("/k/common"),
                PathBuf::from("/k/harness-claude"),
            ],
            template: None,
            deny_network: Vec::new(),
            allow_network: Vec::new(),
            // A cloud sandbox has a TTL, a local one none.
            ttl: workspace
                .is_none()
                .then(|| std::time::Duration::from_secs(195 * 60)),
        }
    }

    #[test]
    fn the_cloud_instance_prefixes_every_call_with_cloud() {
        assert_eq!(args(&SbxBackend::CLOUD.command()), ["--cloud"]);
        assert!(args(&SbxBackend::LOCAL.command()).is_empty());
        assert_eq!(SbxBackend::default().location, Location::Local);
    }

    /// The version is the client binary's, the same for both instances: the cloud instance reads
    /// it without `--cloud` (`sbx --cloud version` was never captured, P2), so a cloud preflight's
    /// version check (P12) never depends on the cloud answering.
    #[test]
    fn the_cloud_instance_reads_the_version_without_cloud() {
        assert_eq!(
            args(&SbxBackend::CLOUD.version_command()),
            ["version", "--json"]
        );
        assert_eq!(
            args(&SbxBackend::LOCAL.version_command()),
            ["version", "--json"]
        );
    }

    #[test]
    fn located_gives_the_instance_for_each_location() {
        for location in [Location::Local, Location::Cloud] {
            assert_eq!(SbxBackend::at(location).location, location);
        }
    }

    #[test]
    fn a_cloud_create_takes_two_kits_no_skills_and_no_workspace() {
        let args = create_args(&spec(None), Location::Cloud).unwrap();

        assert_eq!(
            args,
            [
                "create",
                "--name",
                "sbxm-task-x-claude",
                "--cpus",
                "2",
                "-m",
                "4g",
                "--ttl",
                "3h15m",
                "--on-timeout",
                "delete",
                "--no-input",
                "--kit",
                "/k/common",
                "--kit",
                "/k/harness-claude",
                "claude"
            ]
            .map(OsString::from)
        );
    }

    /// Under the account's deny-all a cloud sandbox reaches only what `--allow-network` names
    /// (decision 361): each host after the kits, on port 443 unless it names its own.
    #[test]
    fn a_cloud_create_allows_each_host_after_the_kits_on_443_unless_it_names_a_port() {
        let mut allowed = spec(None);
        allowed.allow_network = vec!["api.anthropic.com".into(), "example.com:8080".into()];

        let args = create_args(&allowed, Location::Cloud).unwrap();

        assert_eq!(
            args[args.len() - 7..],
            [
                "--kit",
                "/k/harness-claude",
                "--allow-network",
                "api.anthropic.com:443",
                "--allow-network",
                "example.com:8080",
                "claude"
            ]
            .map(OsString::from)
        );
    }

    /// The values of `--allow-network` a cloud create of `hosts` gets.
    fn allow_flags(hosts: &[&str]) -> Vec<String> {
        let mut allowed = spec(None);
        allowed.allow_network = hosts.iter().map(|h| (*h).to_owned()).collect();
        let args = create_args(&allowed, Location::Cloud).unwrap();
        args.windows(2)
            .filter(|w| w[0] == "--allow-network")
            .map(|w| w[1].to_string_lossy().into_owned())
            .collect()
    }

    /// M6 review S-2: a flag per effective host and port, the first one's place kept.
    #[test]
    fn a_cloud_create_allows_each_effective_host_and_port_once() {
        assert_eq!(
            allow_flags(&["example.org", "example.org:443"]),
            ["example.org:443"]
        );
        assert_eq!(
            allow_flags(&["api.anthropic.com:443", "api.anthropic.com"]),
            ["api.anthropic.com:443"]
        );
        assert_eq!(
            allow_flags(&["example.org", "example.org:80"]),
            ["example.org:443", "example.org:80"]
        );
        // A Claude task's profile hosts, then the provider's.
        assert_eq!(
            allow_flags(&[
                "api.anthropic.com:443",
                "example.org",
                "example.org:443",
                "example.org:80",
                "api.anthropic.com",
                "claude.ai",
                "console.anthropic.com",
            ]),
            [
                "api.anthropic.com:443",
                "example.org:443",
                "example.org:80",
                "claude.ai:443",
                "console.anthropic.com:443",
            ]
        );
    }

    /// A local sandbox keeps its network rules in its kit until the second PC checks the flags
    /// there (milestone 6, section 4), so a local create with allows is refused, not dropped.
    #[test]
    fn a_local_create_with_network_allows_is_refused() {
        let mut local = spec(Some("/work/x"));
        local.allow_network = vec!["example.com".into()];

        let err = create_args(&local, Location::Local).unwrap_err();

        assert!(format!("{err:#}").contains("--allow-network"), "{err:#}");
    }

    #[test]
    fn a_cloud_create_with_a_workspace_and_a_local_one_without_are_refused() {
        let cloud = create_args(&spec(Some("/work/x")), Location::Cloud).unwrap_err();
        assert!(format!("{cloud:#}").contains("workspace"), "{cloud:#}");
        let local = create_args(&spec(None), Location::Local).unwrap_err();
        assert!(format!("{local:#}").contains("workspace"), "{local:#}");
        let mut templated = spec(None);
        templated.template = Some("sbxm-dev-claude:abc".into());
        let template = create_args(&templated, Location::Cloud).unwrap_err();
        assert!(format!("{template:#}").contains("template"), "{template:#}");
        // Every cloud sandbox has a TTL (decision 259), and a local one has none.
        let mut endless = spec(None);
        endless.ttl = None;
        let cloud = create_args(&endless, Location::Cloud).unwrap_err();
        assert!(format!("{cloud:#}").contains("TTL"), "{cloud:#}");
        let mut timed = spec(Some("/work/x"));
        timed.ttl = Some(std::time::Duration::from_secs(60));
        let local = create_args(&timed, Location::Local).unwrap_err();
        assert!(format!("{local:#}").contains("TTL"), "{local:#}");
    }

    #[test]
    fn copy_args_name_the_sandbox_and_its_path() {
        assert_eq!(
            copy_in_args(
                "sbxm-task-x-claude",
                Path::new("/host/x.bundle"),
                "/home/agent/x.bundle"
            ),
            [
                "cp",
                "/host/x.bundle",
                "sbxm-task-x-claude:/home/agent/x.bundle"
            ]
            .map(OsString::from)
        );
        assert_eq!(
            copy_out_args(
                "sbxm-task-x-claude",
                "/home/agent/r.md",
                Path::new("/host/r.md")
            ),
            ["cp", "sbxm-task-x-claude:/home/agent/r.md", "/host/r.md"].map(OsString::from)
        );
    }

    /// `sbx` 0.55.2 answers a copy out of a symlink as if the path weren't there
    /// (`sbx-cloud-cp-symlink-refused.txt`, milestone 6 slice 4), so it is missing too: nothing is
    /// written on the host. Any other failure is an error.
    #[test]
    fn a_copy_out_of_a_missing_path_or_a_symlink_is_missing() {
        assert_eq!(
            copy_out_result(false, b"", CP_NOT_FOUND.as_bytes()).unwrap(),
            CopyOut::Missing
        );
        assert_eq!(
            copy_out_result(false, b"", CP_SYMLINK.as_bytes()).unwrap(),
            CopyOut::Missing
        );
        let err = copy_out_result(false, b"", b"error: connection reset").unwrap_err();
        assert!(format!("{err:#}").contains("connection reset"), "{err:#}");
        assert_eq!(copy_out_result(true, b"", b"").unwrap(), CopyOut::Copied);
    }

    /// A cloud start checks the worker's provider secret through the cloud instance, whose
    /// `secret ls --json` has the local shape: two global logins and a sandbox-scoped secret.
    #[test]
    fn the_cloud_secret_ls_keeps_the_global_service_logins() {
        let json = include_str!("fixtures/sbx-cloud-secret-ls.json");
        assert_eq!(parse_secret_ls(json).unwrap(), ["anthropic", "openai"]);
    }

    /// A login scoped to one sandbox isn't the global one a cloud task needs (decision 256).
    #[test]
    fn a_login_only_at_a_sandbox_scope_is_not_listed() {
        let json = r#"{"secrets": [
            {"scope": "sbxm-task-x-claude", "type": "service", "name": "anthropic",
             "secret_type": "oauth_refresh", "created_at": "2026-10-23T19:18:44Z"}
        ]}"#;
        assert_eq!(parse_secret_ls(json).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn parses_the_cloud_ls_json() {
        assert_eq!(
            parse_ls(CLOUD_LS).unwrap(),
            [SandboxInfo {
                name: "sbxm-m6-capture".into(),
                agent: "shell".into(),
                status: "running".into(),
            }]
        );
        assert_eq!(parse_ls(CLOUD_LS_EMPTY).unwrap(), []);
    }

    // Milestone 4 slice 8 (decision 259): `status` and `doctor` show a cloud sandbox's shape and
    // time left, from the same `ls --json`.
    #[test]
    fn parses_the_cloud_ls_json_with_its_shape_and_expiry() {
        assert_eq!(
            parse_ls_detailed(CLOUD_LS).unwrap(),
            [SandboxDetail {
                name: "sbxm-m6-capture".into(),
                status: "running".into(),
                cpus: Some(2),
                memory_mib: Some(4096),
                expires_at: Some("2026-12-10T01:34:12.431484Z".into()),
                created_at: Some("2026-12-10T01:19:11.368035Z".into()),
                ttl_paused: false,
            }]
        );
        assert_eq!(parse_ls_detailed(CLOUD_LS_EMPTY).unwrap(), []);
    }

    // Milestone 6 slice 2 (P3): a stopped cloud sandbox has `ttl_paused: true` and no
    // `expires_at` on 0.55.2; captured while it was still `stopping`.
    #[test]
    fn a_stopped_cloud_ls_entry_has_its_ttl_paused_and_no_expiry() {
        assert_eq!(
            parse_ls_detailed(CLOUD_LS_STOPPED).unwrap(),
            [SandboxDetail {
                name: "sbxm-m6-capture".into(),
                status: "stopping".into(),
                cpus: Some(2),
                memory_mib: Some(4096),
                expires_at: None,
                created_at: Some("2026-12-10T01:19:11.368035Z".into()),
                ttl_paused: true,
            }]
        );
    }

    #[test]
    fn a_local_ls_entry_without_shape_or_expiry_parses_with_none() {
        let json = r#"[{"name": "sbxm-a-claude", "agent": "claude", "status": "running"}]"#;
        assert_eq!(
            parse_ls_detailed(json).unwrap(),
            [SandboxDetail {
                name: "sbxm-a-claude".into(),
                status: "running".into(),
                cpus: None,
                memory_mib: None,
                expires_at: None,
                created_at: None,
                ttl_paused: false,
            }]
        );
    }

    #[test]
    fn the_0_46_ls_wrapper_is_refused() {
        let err = parse_ls(r#"{"sandboxes": []}"#).unwrap_err();
        assert!(
            format!("{err:#}").contains("unexpected `sbx ls --json` output"),
            "{err:#}"
        );
    }

    #[test]
    fn the_cloud_instance_lists_with_cloud() {
        assert_eq!(
            args(&SbxBackend::CLOUD.ls_command()),
            ["--cloud", "ls", "--json"]
        );
        assert_eq!(args(&SbxBackend::LOCAL.ls_command()), ["ls", "--json"]);
    }

    // Milestone 4 slice 4 (decision 256, S14 Q2, P2 point 6): a secret scoped to one cloud sandbox
    // takes a literal value and no placeholder, is listed by `scope`/`name`, and is removed by its
    // service name; the cloud's `rm` of the sandbox leaves it behind.

    fn fake() -> ScopedSecret {
        ScopedSecret {
            host: "postman-echo.com".into(),
            env: "P2_FAKE".into(),
            value: "fake-value-NOT-REAL".into(),
        }
    }

    #[test]
    fn a_scoped_secret_is_set_by_value_in_the_cloud_and_refused_here() {
        assert_eq!(
            set_scoped_args(Location::Cloud, "sbxm-task-x-claude", &fake()).unwrap(),
            [
                "secret",
                "set-custom",
                "--host",
                "postman-echo.com",
                "--env",
                "P2_FAKE",
                "--value",
                "fake-value-NOT-REAL",
                "--sandbox",
                "sbxm-task-x-claude"
            ]
        );
        let local = set_scoped_args(Location::Local, "sbxm-task-x-claude", &fake()).unwrap_err();
        let shown = format!("{local:#}");
        assert!(shown.contains("--command"), "{shown}");
        assert!(!shown.contains("NOT-REAL"), "{shown}");
    }

    /// The value never reaches a message: not through `Debug`, not through a failed set's error.
    #[test]
    fn a_scoped_secret_never_shows_its_value() {
        let debug = format!("{:?}", fake());
        assert!(
            debug.contains("P2_FAKE") && !debug.contains("NOT-REAL"),
            "{debug}"
        );
        let error = set_scoped_failed("sbxm-task-x-claude", &fake(), "exit status: 1");
        assert!(
            error.contains("P2_FAKE")
                && error.contains("postman-echo.com")
                && error.contains("sbxm-task-x-claude"),
            "{error}"
        );
        assert!(!error.contains("NOT-REAL"), "{error}");
    }

    /// `sbx --cloud secret ls --json` (sbx 0.46.0, P2): every entry whose `scope` is the sandbox,
    /// by its `name`; the global logins and another sandbox's secrets are not.
    #[test]
    fn the_secrets_scoped_to_a_sandbox_are_listed_by_name() {
        let json = include_str!("fixtures/sbx-cloud-secret-ls.json");
        assert_eq!(
            parse_scoped_secrets(json, "sbxm-p2-capture").unwrap(),
            ["postman-echo-com"]
        );
        assert_eq!(
            parse_scoped_secrets(json, "sbxm-task-x-claude").unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_scoped_secrets(json, "global").unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_secret_is_removed_by_its_service_name_in_its_scope() {
        assert_eq!(
            remove_secret_args("postman-echo-com", "sbxm-p2-capture"),
            [
                "secret",
                "rm",
                "postman-echo-com",
                "--sandbox",
                "sbxm-p2-capture",
                "-f"
            ]
        );
    }

    /// `sbx-cloud-secret-rm-not-found.txt`: one already gone counts as removed.
    #[test]
    fn a_secret_already_gone_counts_as_removed() {
        let gone = include_str!("fixtures/sbx-cloud-secret-rm-not-found.txt");
        assert!(secret_gone(b"", gone.as_bytes()));
        assert!(!secret_gone(
            b"",
            b"error: sbxcloud: temporarily unavailable"
        ));
        assert!(!secret_gone(b"", b""));
    }
}

// Issue 114: the output of `sbx create` and `sbx rm` is copied line by line to the screen and to
// the calling task's own log.
#[cfg(test)]
mod output_log_tests {
    use super::*;
    use std::cell::RefCell;

    /// What [`copy_lines`] printed on each screen stream, logged, and kept of stderr.
    struct Copied {
        out: String,
        err: String,
        logged: Option<Vec<String>>,
        kept: String,
    }

    fn copy(stdout: &str, stderr: &str, show_err: bool, with_log: bool) -> Copied {
        let logged = RefCell::new(Vec::new());
        let log = |line: &str| logged.borrow_mut().push(line.to_owned());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut kept = StderrTail::default();
        copy_lines(
            stdout.as_bytes(),
            stderr.as_bytes(),
            show_err,
            if with_log { Some(&log) } else { None },
            (&mut out, &mut err),
            &mut kept,
        );
        Copied {
            out: String::from_utf8(out).unwrap(),
            err: String::from_utf8(err).unwrap(),
            logged: with_log.then(|| logged.into_inner()),
            kept: String::from_utf8(kept.kept).unwrap(),
        }
    }

    /// Boundary cases 1 and 2: every line on the screen and in the log, in order.
    #[test]
    fn every_stdout_line_reaches_the_screen_and_the_log_in_order() {
        let pull = "RESOLVE SETUP\nPREPARE IMAGE\nCONFIGURE AGENT\n";

        let copied = copy(pull, "", true, true);

        assert_eq!(copied.out, pull);
        assert_eq!(
            copied.logged.unwrap(),
            ["RESOLVE SETUP", "PREPARE IMAGE", "CONFIGURE AGENT"]
        );
    }

    #[test]
    fn a_shown_stderr_line_reaches_the_screen_the_log_and_the_kept_tail() {
        let copied = copy("", "pulling image\r\n", true, true);

        assert_eq!(copied.err, "pulling image\r\n");
        assert_eq!(copied.logged.unwrap(), ["pulling image"]);
        assert_eq!(copied.kept, "pulling image\r\n");
    }

    /// `sbx rm`'s stderr is held back from the screen, so from the log too; its error keeps it.
    #[test]
    fn a_held_back_stderr_is_kept_for_the_error_and_neither_shown_nor_logged() {
        let copied = copy("removed\n", "sandbox 'x' not found\n", false, true);

        assert_eq!(copied.err, "");
        assert_eq!(copied.logged.unwrap(), ["removed"]);
        assert_eq!(copied.kept, "sandbox 'x' not found\n");
    }

    /// Boundary case 6: a last line with no newline is still shown and logged.
    #[test]
    fn a_last_line_with_no_newline_is_still_logged() {
        let copied = copy("one\ntwo", "three", true, true);

        assert_eq!(copied.out, "one\ntwo");
        assert_eq!(copied.err, "three");
        let mut logged = copied.logged.unwrap();
        logged.sort();
        assert_eq!(logged, ["one", "three", "two"]);
    }

    /// Boundary case 4: with no log, the lines are on the screen only.
    #[test]
    fn with_no_log_the_lines_are_on_the_screen_only() {
        let copied = copy("a\n", "b\n", true, false);

        assert_eq!(copied.out, "a\n");
        assert_eq!(copied.err, "b\n");
        assert!(copied.logged.is_none());
    }
}

// Boundary case 5 of issue 114: a failing child's lines are copied before its status comes back.
#[cfg(all(test, target_os = "linux"))]
mod output_log_failure_tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn the_lines_before_a_failure_are_logged_and_the_status_is_returned() {
        let logged = RefCell::new(Vec::new());
        let log = |line: &str| logged.borrow_mut().push(line.to_owned());
        let mut command = Command::new("sh");
        command.args(["-c", "echo PREPARE IMAGE; echo boom >&2; exit 3"]);

        let (status, kept) = run_copying(command, true, Some(&log)).unwrap();

        assert_eq!(status.code(), Some(3));
        let mut logged = logged.into_inner();
        logged.sort();
        assert_eq!(logged, ["PREPARE IMAGE", "boom"]);
        assert_eq!(String::from_utf8(kept.kept).unwrap(), "boom\n");
    }
}

// Issue 445: the sign-in check's `sbx ls --json` keeps stdin closed, so a signed-out `sbx` fails
// instead of starting its interactive sign-in and waiting.
#[cfg(all(test, target_os = "linux"))]
mod sign_in_tests {
    use super::*;

    #[test]
    fn the_ls_command_runs_with_stdin_closed_even_when_set_up_otherwise() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "readlink /proc/self/fd/0"])
            .stdin(Stdio::piped());

        let output = unprompted_output(command).unwrap();

        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "/dev/null");
    }
}

// Milestone 4 slice 7 (P9 (a) with (i), decisions 255, 264): a strict cloud sandbox's list of
// allowed hosts and the per-sandbox deny rules that close the build hosts.
#[cfg(test)]
mod cloud_policy_tests {
    use super::*;
    use crate::backend::Location;

    /// `sbx --cloud policy ls <name> --json`: the 0.46 capture's host in the account capture's
    /// 0.55.2 shape; it matches a per-sandbox capture on 0.55.2 (2026-12-18, #769).
    const CLOUD_POLICY_LS: &str = include_str!("fixtures/sbx-cloud-policy-ls.json");
    /// `sbx --cloud policy ls --json` (v0.55.2, 2026-12-09), the account default: nothing allowed.
    const CLOUD_POLICY_LS_GLOBAL: &str = include_str!("fixtures/sbx-cloud-policy-ls-global.json");

    #[test]
    fn cloud_policy_ls_args_name_the_sandbox() {
        assert_eq!(
            cloud_policy_ls_args("sbxm-task-x-claude"),
            ["policy", "ls", "sbxm-task-x-claude", "--json"]
        );
    }

    #[test]
    fn cloud_policy_deny_args_deny_one_host_in_one_sandbox() {
        assert_eq!(
            cloud_policy_deny_args("sbxm-task-x-claude", "api.x.ai"),
            [
                "policy",
                "deny",
                "network",
                "--sandbox",
                "sbxm-task-x-claude",
                "api.x.ai"
            ]
        );
    }

    #[test]
    fn parses_the_hosts_a_cloud_sandbox_allows() {
        assert_eq!(
            parse_cloud_policy_ls(CLOUD_POLICY_LS).unwrap(),
            ["postman-echo.com"]
        );
        assert!(
            parse_cloud_policy_ls(CLOUD_POLICY_LS_GLOBAL)
                .unwrap()
                .is_empty()
        );
    }

    /// The claude agent's built-in hosts as S17 saw them, in the same shape.
    #[test]
    fn parses_a_list_of_the_claude_agents_built_in_hosts() {
        let json = r#"{"mode": "deny-all", "allow_networks": ["api.anthropic.com", "claude.ai",
            "console.anthropic.com", "api.github.com", "github.com", "api.x.ai", "openrouter.ai"],
            "deny_networks": [], "http": []}"#;

        let hosts = parse_cloud_policy_ls(json).unwrap();

        assert_eq!(hosts.len(), 7);
        assert_eq!(hosts[0], "api.anthropic.com");
        assert_eq!(hosts[6], "openrouter.ai");
    }

    /// Fails closed: a list sbxm can't read is an error, never an empty list.
    #[test]
    fn an_unparsable_or_incomplete_cloud_list_is_an_error() {
        for json in [
            "not json",
            r#"{"deny_networks": [], "mode": "deny-all"}"#,
            r#"{"allow_networks": "github.com"}"#,
            // The 0.46 key: a list in the old shape is not read as empty.
            r#"{"allowNetworks": ["github.com"], "mode": "deny-all"}"#,
            "",
        ] {
            let err = parse_cloud_policy_ls(json).unwrap_err();
            assert!(format!("{err:#}").contains("policy ls"), "{err:#}");
        }
    }

    /// The local instance never runs them: a local `policy ls` has another shape.
    #[test]
    fn the_local_instance_refuses_the_cloud_policy_calls() {
        let local = SbxBackend::at(Location::Local);
        assert!(local.cloud_allowed_hosts("sb").is_err());
        assert!(local.cloud_deny_host("sb", "api.x.ai").is_err());
        assert!(local.cloud_policy_mode().is_err());
    }

    /// The account's mode, for `doctor`'s deny-all check (milestone 6, P8): `policy ls` with no
    /// sandbox. A list without a mode is an error, so the check fails closed.
    #[test]
    fn the_account_policy_mode_is_read_from_policy_ls_without_a_sandbox() {
        assert_eq!(cloud_account_policy_ls_args(), ["policy", "ls", "--json"]);
        assert_eq!(
            parse_cloud_policy_mode(CLOUD_POLICY_LS_GLOBAL).unwrap(),
            "deny-all"
        );
        // Made up: no capture has another mode.
        assert_eq!(
            parse_cloud_policy_mode(r#"{"mode": "allow-all", "allow_networks": []}"#).unwrap(),
            "allow-all"
        );
        for json in ["not json", r#"{"allow_networks": []}"#, r#"{"mode": 3}"#] {
            let err = parse_cloud_policy_mode(json).unwrap_err();
            assert!(format!("{err:#}").contains("policy ls"), "{err:#}");
        }
    }
}
