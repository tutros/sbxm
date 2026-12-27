//! Issues 539 and 800: the dependency between the software factory and the sandbox side runs one
//! way, factory -> sandbox. No sandbox-side source file names a factory module; what both sides
//! need lives in `src/shared/` (or `src/backend/`), and `src/main.rs` or the factory side hands
//! in anything else.

use std::path::{Path, PathBuf};

/// The factory's folders under `src/`, each a top-level module with everything in it.
const FACTORY_DIRS: [&str; 6] = ["task", "run", "eval", "github", "status", "factory"];
/// The factory's top-level modules that are one file each.
const FACTORY_FILES: [&str; 2] = ["title", "notify"];
/// The factory's commands under `src/commands/`, besides every `task_*` one.
const FACTORY_COMMANDS: [&str; 5] = ["run", "run_init", "run_review", "run_show", "status"];
/// The files that name both sides until milestone 7 splits them: not checked.
const WIRING: [&str; 3] = ["main.rs", "cli.rs", "lib.rs"];

/// Whether the module at `path` (from the crate's root) is the factory's, or inside it.
fn is_factory<S: AsRef<str>>(path: &[S]) -> bool {
    let mut parts = path.iter().map(AsRef::as_ref);
    match parts.next() {
        Some("commands") => parts
            .next()
            .is_some_and(|c| c.starts_with("task_") || FACTORY_COMMANDS.contains(&c)),
        Some(first) => FACTORY_DIRS.contains(&first) || FACTORY_FILES.contains(&first),
        None => false,
    }
}

/// Whether the source file at `file`, from `src/`, is the factory's: in one of its folders
/// ([`FACTORY_DIRS`] and `commands/task_loop/`), or one of its files where the list has it. A
/// reference is judged by [`is_factory`]; a folder that only shares a factory name is checked.
fn is_factory_file(file: &Path) -> bool {
    let parts: Vec<String> = file
        .iter()
        .map(|part| part.to_string_lossy().into_owned())
        .collect();
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    match parts[..] {
        ["commands", "task_loop", _, ..] => true,
        ["commands", name] => name
            .strip_suffix(".rs")
            .is_some_and(|stem| is_factory(&["commands", stem])),
        [name] => name
            .strip_suffix(".rs")
            .is_some_and(|stem| FACTORY_FILES.contains(&stem)),
        [dir, ..] => FACTORY_DIRS.contains(&dir),
        [] => false,
    }
}

/// The module path of the source file at `file`, from `src/`.
fn module_of(file: &Path) -> Vec<String> {
    let mut module: Vec<String> = file
        .with_extension("")
        .iter()
        .map(|part| part.to_string_lossy().into_owned())
        .collect();
    if module.last().is_some_and(|last| last == "mod") {
        module.pop();
    }
    module
}

fn src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn rust_files_under(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files_under(&path, files);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
}

/// Every `.rs` file under `src` that is neither the factory's nor wiring, so a new file is
/// checked without anyone listing it.
fn sandbox_side_of(src: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    rust_files_under(src, &mut files);
    files.retain(|path| {
        let file = path.strip_prefix(src).unwrap();
        !WIRING.iter().any(|w| file == Path::new(w)) && !is_factory_file(file)
    });
    files.sort();
    files
}

fn sandbox_side() -> Vec<PathBuf> {
    sandbox_side_of(&src())
}

/// `module:line` for each line of `files` (under `src`) that `naming` finds in its code.
fn offending(
    src: &Path,
    files: &[PathBuf],
    naming: impl Fn(&Path, &str) -> Vec<usize>,
) -> Vec<String> {
    files
        .iter()
        .flat_map(|path| {
            let text = std::fs::read_to_string(path)
                .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
            let file = path.strip_prefix(src).unwrap();
            let shown = module_of(file).join("::");
            naming(file, &text)
                .into_iter()
                .map(move |line| format!("{shown}:{line}"))
        })
        .collect()
}

/// The code of each line of `text`. The whole file is read as one, so a comment (`//`, a nested
/// `/* */`) or a literal (a string, raw string or char, over any number of lines) leaves only its
/// line breaks; a literal becomes `""` where it starts, and a comment a space, so the words
/// around it stay apart.
fn code_lines(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut code = String::new();
    let mut i = 0;
    while i < chars.len() {
        match skipped(&chars, i) {
            Some((end, literal)) => {
                code.push_str(if literal { "\"\"" } else { " " });
                code.extend(chars[i..end].iter().filter(|c| **c == '\n'));
                i = end;
            }
            None => {
                code.push(chars[i]);
                i += 1;
            }
        }
    }
    code.split('\n').map(str::to_owned).collect()
}

/// For a comment or literal starting at `at`: the index past its end, and whether it is a
/// literal. `None` for anything else (a lifetime's `'` included).
fn skipped(chars: &[char], at: usize) -> Option<(usize, bool)> {
    let get = |i: usize| chars.get(i).copied();
    let in_ident = |i: usize| chars[i].is_alphanumeric() || chars[i] == '_';
    // The `b` of `br"` and the `c` of `cr"` are part of the raw string's opening.
    let prefixed = at > 0 && matches!(chars[at - 1], 'b' | 'c') && !(at > 1 && in_ident(at - 2));
    let after_ident = at > 0 && in_ident(at - 1) && !prefixed;
    let find = |from: usize, close: &dyn Fn(usize) -> bool| {
        (from..chars.len())
            .find(|i| close(*i))
            .unwrap_or(chars.len())
    };
    match (chars[at], get(at + 1)) {
        ('/', Some('/')) => Some((find(at, &|i| chars[i] == '\n'), false)),
        ('/', Some('*')) => Some((block_comment_end(chars, at), false)),
        ('"', _) => {
            let close = find(at + 1, &|i| chars[i] == '"' && !escaped(chars, i));
            Some(((close + 1).min(chars.len()), true))
        }
        ('r', Some('"' | '#')) if !after_ident => {
            let hashes = chars[at + 1..].iter().take_while(|c| **c == '#').count();
            if get(at + 1 + hashes) != Some('"') {
                return None;
            }
            let close = find(at + 2 + hashes, &|i| {
                chars[i] == '"' && (1..=hashes).all(|h| get(i + h) == Some('#'))
            });
            Some(((close + 1 + hashes).min(chars.len()), true))
        }
        ('\'', Some('\\')) => {
            let close = find(at + 3, &|i| chars[i] == '\'');
            Some(((close + 1).min(chars.len()), true))
        }
        ('\'', Some(_)) if get(at + 2) == Some('\'') => Some((at + 3, true)),
        _ => None,
    }
}

/// Whether the char at `at` follows an odd run of backslashes (an escaped quote).
fn escaped(chars: &[char], at: usize) -> bool {
    chars[..at].iter().rev().take_while(|c| **c == '\\').count() % 2 == 1
}

/// The index past the `*/` closing the block comment that opens at `at`, nested ones counted.
fn block_comment_end(chars: &[char], at: usize) -> usize {
    let mut depth = 0;
    let mut i = at;
    while i + 1 < chars.len() {
        match (chars[i], chars[i + 1]) {
            ('/', '*') => {
                depth += 1;
                i += 2;
            }
            ('*', '/') => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return i;
                }
            }
            _ => i += 1,
        }
    }
    chars.len()
}

/// The names, `::`s and other characters of `text`'s code, each with its line (1-based).
fn tokens(text: &str) -> Vec<(String, usize)> {
    let word = |c: &char| c.is_alphanumeric() || *c == '_';
    let mut tokens = Vec::new();
    for (i, line) in code_lines(text).iter().enumerate() {
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if c.is_whitespace() {
                continue;
            }
            let mut token = c.to_string();
            // `r#name` stays one token, so it is never taken for a keyword ([`name_of`] reads it).
            let mut ahead = chars.clone();
            if c == 'r' && ahead.next() == Some('#') && ahead.peek().is_some_and(word) {
                chars = ahead;
                token.push('#');
            }
            if word(&c) {
                while let Some(next) = chars.next_if(word) {
                    token.push(next);
                }
            } else if c == ':' && chars.next_if_eq(&':').is_some() {
                token.push(':');
            }
            tokens.push((token, i + 1));
        }
    }
    tokens
}

/// The name a token stands for: `r#` only lets it be written.
fn name_of(token: &str) -> String {
    token.strip_prefix("r#").unwrap_or(token).to_owned()
}

fn token(tokens: &[(String, usize)], at: usize) -> Option<&str> {
    tokens.get(at).map(|(token, _)| token.as_str())
}

/// Reads the path or `{..}` group at `at` into `paths`, each after `prefix` (`a::{b, c::d}` gives
/// `a::b` and `a::c::d`); returns the index past it.
fn tree(
    tokens: &[(String, usize)],
    at: usize,
    prefix: &[String],
    paths: &mut Vec<Vec<String>>,
) -> usize {
    match token(tokens, at) {
        None => at,
        // Another crate's tree (`::std::{..}`), wherever it sits: read past it, keep nothing.
        Some("::") => tree(tokens, at + 1, prefix, &mut Vec::new()),
        Some("{") => {
            let mut i = at + 1;
            while !matches!(token(tokens, i), None | Some("}")) {
                i = tree(tokens, i, prefix, paths);
                // An alias's own name is left out: the path is what counts.
                while !matches!(token(tokens, i), None | Some("}" | ",")) {
                    i += 1;
                }
                if token(tokens, i) == Some(",") {
                    i += 1;
                }
            }
            i + 1
        }
        Some(name) => {
            let mut path = prefix.to_vec();
            path.push(name_of(name));
            if token(tokens, at + 1) == Some("::") {
                return tree(tokens, at + 2, &path, paths);
            }
            // Marked like a glob: either way other names now reach what the path holds.
            if token(tokens, at + 1) == Some("as") {
                path.push("*".to_owned());
            }
            paths.push(path);
            at + 1
        }
    }
}

/// `path`, written in the module `here`, from the crate's root; `None` for a path that starts
/// outside it. In `commands/mod.rs` a bare name is one of its modules.
fn from_root(path: &[String], here: &[String]) -> Option<Vec<String>> {
    let supers = path.iter().take_while(|part| *part == "super").count();
    let mut resolved = match path[0].as_str() {
        "crate" => path[1..].to_vec(),
        "commands" => path.to_vec(),
        "self" => [here, &path[1..]].concat(),
        "super" => {
            let kept = here.len().saturating_sub(supers);
            [&here[..kept], &path[supers..]].concat()
        }
        _ if here == ["commands"] => [here, path].concat(),
        _ => return None,
    };
    // `a::{self}` is `a`.
    resolved.retain(|part| part != "self");
    Some(resolved)
}

/// Each module the code of `file` (from `src/`) names, as `(line, path from the crate's root)`:
/// every `use` tree, every other path with a `::` (`crate::`, `self::`, `super::` with inline
/// modules counted, a bare `commands::`, a child's name in `commands/mod.rs`), and each
/// `mod x;` that isn't `pub mod x;`.
fn crate_paths(file: &Path, text: &str) -> Vec<(usize, Vec<String>)> {
    let tokens = tokens(text);
    let module = module_of(file);
    let mut inline: Vec<(String, usize)> = Vec::new();
    let mut depth = 0;
    let mut found = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let (name, line) = &tokens[i];
        let mut here = module.clone();
        here.extend(inline.iter().map(|(name, _)| name.clone()));
        let starts_a_path =
            token(&tokens, i + 1) == Some("::") && (i == 0 || tokens[i - 1].0 != "::");
        let tree_at = match name.as_str() {
            "{" => {
                depth += 1;
                if i >= 2 && tokens[i - 2].0 == "mod" {
                    inline.push((name_of(&tokens[i - 1].0), depth));
                }
                None
            }
            "}" => {
                if inline.last().is_some_and(|(_, at)| *at == depth) {
                    inline.pop();
                }
                depth -= 1;
                None
            }
            "mod" => {
                let public = i > 0 && tokens[i - 1].0 == "pub";
                if !public && token(&tokens, i + 2) == Some(";") {
                    here.push(name_of(&tokens[i + 1].0));
                    found.push((*line, here.clone()));
                }
                None
            }
            "use" => Some(i + 1),
            _ => starts_a_path.then_some(i),
        };
        let Some(at) = tree_at else {
            i += 1;
            continue;
        };
        let mut paths = Vec::new();
        i = tree(&tokens, at, &[], &mut paths);
        found.extend(
            paths
                .iter()
                .filter_map(|path| from_root(path, &here))
                .map(|path| (*line, path)),
        );
    }
    found
}

/// The lines of `file`'s code naming a path `matches` accepts, each once.
fn lines_naming(file: &Path, text: &str, matches: impl Fn(&[String]) -> bool) -> Vec<usize> {
    let mut lines: Vec<usize> = crate_paths(file, text)
        .into_iter()
        .filter(|(_, path)| matches(path))
        .map(|(line, _)| line)
        .collect();
    lines.dedup();
    lines
}

/// The lines of `file`'s code naming a factory module, or taking every name (a glob) or another
/// name (an alias) for `commands` or the crate's root, which hold factory modules.
fn naming_factory(file: &Path, text: &str) -> Vec<usize> {
    lines_naming(file, text, |path| {
        let parts: Vec<&str> = path.iter().map(String::as_str).collect();
        is_factory(path) || matches!(parts[..], ["*"] | ["commands", "*"])
    })
}

/// The lines of `text` whose code names `crate::task`, directly or in a
/// `use crate::{.., task, ..}` group.
fn naming_task(text: &str) -> Vec<usize> {
    lines_naming(Path::new("lib.rs"), text, |path| {
        path.first().is_some_and(|first| first == "task")
    })
}

/// [`naming_factory`] for a file at `parts` under `src/`.
fn naming_factory_in(parts: &[&str], text: &str) -> Vec<usize> {
    naming_factory(&parts.iter().collect::<PathBuf>(), text)
}

#[test]
fn task_boundary_no_sandbox_side_file_names_a_factory_module() {
    let offending = offending(&src(), &sandbox_side(), naming_factory);

    assert!(
        offending.is_empty(),
        "the sandbox side must not name factory code (issues 539, 800); move the helper to \
         src/shared/ or hand the data in: {offending:#?}"
    );
}

/// The narrower rule of issue 539, for the factory modules it covered.
#[test]
fn task_boundary_run_eval_and_github_never_name_crate_task() {
    let src = src();
    let mut files = Vec::new();
    for dir in ["run", "eval", "github"] {
        rust_files_under(&src.join(dir), &mut files);
    }
    for file in ["run.rs", "run_review.rs"] {
        files.push(src.join("commands").join(file));
    }

    let offending = offending(&src, &files, |_, text| naming_task(text));

    assert!(
        offending.is_empty(),
        "run, eval and github must not name crate::task (issue 539): {offending:?}"
    );
}

#[test]
fn task_boundary_lists_existing_files() {
    let src = src();
    for dir in FACTORY_DIRS {
        assert!(src.join(dir).is_dir(), "src/ has no folder {dir}");
    }
    for file in FACTORY_FILES {
        assert!(
            src.join(format!("{file}.rs")).is_file(),
            "src/ has no {file}.rs"
        );
    }
    for command in FACTORY_COMMANDS {
        let file = src.join("commands").join(format!("{command}.rs"));
        assert!(file.is_file(), "src/commands/ has no {command}.rs");
    }
    assert!(src.join("commands").join("task_loop").is_dir());
    for file in WIRING {
        assert!(src.join(file).is_file(), "src/ has no {file}");
    }
}

#[test]
fn task_boundary_flags_a_new_sandbox_side_file_without_listing_it() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path();
    let write = |file: &str, text: &str| {
        let path = file
            .split('/')
            .fold(src.to_owned(), |path, part| path.join(part));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("brand_new.rs", "use crate::run;\n");
    write("commands/brand_new.rs", "\nuse super::run_show;\n");
    // Review M-2: only the listed folders are exempt as a whole, and the listed files only
    // where they are.
    for file in [
        "commands/task_support/brand_new.rs",
        "notify/helper.rs",
        "title/helper.rs",
        "commands/new/helper.rs",
        "commands/run/helper.rs",
        "backend/status/helper.rs",
        "backend/notify.rs",
        "commands/shared/task_x.rs",
    ] {
        write(file, "use crate::run;\n");
    }
    for file in [
        "status/new.rs",
        "task/deep/new.rs",
        "commands/task_loop/new.rs",
        "commands/task_new.rs",
        "commands/run_show.rs",
        "notify.rs",
        "title.rs",
        "main.rs",
    ] {
        write(file, "use crate::run;\n");
    }

    let mut found = offending(src, &sandbox_side_of(src), naming_factory);
    found.sort();

    assert_eq!(
        found,
        [
            "backend::notify:1",
            "backend::status::helper:1",
            "brand_new:1",
            "commands::brand_new:2",
            "commands::new::helper:1",
            "commands::run::helper:1",
            "commands::shared::task_x:1",
            "commands::task_support::brand_new:1",
            "notify::helper:1",
            "title::helper:1",
        ]
    );
}

#[test]
fn task_boundary_flags_every_factory_module() {
    let text = "use crate::task;\nuse crate::run::x;\nuse crate::eval;\nuse crate::github::x;\n\
                use crate::status;\nuse crate::title;\nfn f() { crate::notify::send(); }\n\
                use crate::commands::run;\nuse crate::commands::run_init;\n\
                use crate::commands::run_review;\nuse crate::commands::run_show;\n\
                use crate::commands::status;\nuse crate::commands::task_new_one;\n\
                use crate::commands::{new, task_loop::x};\n";

    assert_eq!(
        naming_factory_in(&["slot.rs"], text),
        (1..=14).collect::<Vec<_>>()
    );
}

#[test]
fn task_boundary_ignores_longer_names_and_sandbox_commands() {
    let text = "use crate::tasks;\nuse crate::runner::x;\nuse crate::status_line;\n\
                use crate::commands::{new, open, template_ls};\nuse crate::shared::task;\n";

    assert!(naming_factory_in(&["slot.rs"], text).is_empty());
}

#[test]
fn task_boundary_flags_factory_modules_in_crate_groups() {
    let text = "use crate::{config, run::results};\nuse crate::{status as s};\nuse crate::{\n    \
                config,\n    commands::{new, run_show},\n};\n";

    assert_eq!(naming_factory_in(&["slot.rs"], text), [1, 2, 3]);
}

#[test]
fn task_boundary_resolves_super_from_the_files_module() {
    let new = &["commands", "new.rs"];
    assert_eq!(
        naming_factory_in(new, "use super::task_loop;\nuse super::new;\n"),
        [1]
    );
    assert_eq!(naming_factory_in(new, "use super::{new, run};\n"), [1]);
    // In an inline module `super` is the file itself, so its `run` is no factory command.
    let inline = "mod tests {\n    use super::run;\n    use super::super::run_show;\n}\n\
                  use super::status;\n";
    assert_eq!(naming_factory_in(new, inline), [3, 5]);
    assert_eq!(naming_factory_in(&["slot.rs"], "use super::run;\n"), [1]);
    // A raw name spelled like a keyword is no keyword: `inner` still ends at its brace.
    let raw = "pub mod inner {\n    pub fn identity(r#use: u8) -> u8 {\n        r#use\n    }\n}\n";
    assert_eq!(
        naming_factory_in(new, &format!("{raw}pub use super::task_loop;\n")),
        [6]
    );
    assert!(naming_factory_in(new, &format!("{raw}pub use super::new;\n")).is_empty());
    assert_eq!(
        naming_factory_in(&["commands", "mod.rs"], "mod r#run;\n"),
        [1]
    );
    assert!(naming_factory_in(&["backend", "sbx.rs"], "use super::run;\n").is_empty());
}

#[test]
fn task_boundary_checks_commands_mod_beyond_its_pub_mod_lines() {
    let file = &["commands", "mod.rs"];

    assert!(naming_factory_in(file, "pub mod run;\npub mod task_loop;\n").is_empty());
    assert_eq!(
        naming_factory_in(
            file,
            "pub use task_status::x;\nfn f() { self::run::run(); }\n"
        ),
        [1, 2]
    );
}

/// Review M-1: a module named with no `::` after it (a re-export, an import group, a `mod`).
#[test]
fn task_boundary_flags_a_bare_factory_module_in_commands_mod() {
    let file = &["commands", "mod.rs"];
    for text in [
        "pub use task_status as tasks;\n",
        "use task_status;\n",
        "use {new as create, task_status as tasks};\n",
        "mod task_status;\n",
        "pub(crate) mod run;\n",
    ] {
        assert_eq!(naming_factory_in(file, text), [1], "{text}");
    }
    let allowed = "pub mod task_status;\nuse {new as create, open};\npub use new as create;\n\
                   mod helpers;\n";
    assert!(naming_factory_in(file, allowed).is_empty());
}

/// Review M-1's kind: a glob or an alias of `commands` or the crate's root reaches the factory
/// modules under names the check can't follow.
#[test]
fn task_boundary_flags_a_glob_or_alias_of_a_parent_of_factory_modules() {
    let new = &["commands", "new.rs"];
    for text in [
        "use super::*;\n",
        "use crate::*;\n",
        "use crate::commands::*;\n",
        "use crate::commands as c;\n",
        "use crate::commands::{self as c};\n",
        "use crate as sbx;\n",
        "use super as all;\n",
    ] {
        assert_eq!(naming_factory_in(new, text), [1], "{text}");
    }
    // `super` in an inline module is the file itself, and a sandbox module may be renamed.
    let allowed = "mod tests {\n    use super::*;\n}\nuse crate::config as settings;\n\
                   use crate::commands;\nuse crate::commands::new as create;\n\
                   use std::fmt::*;\n";
    assert!(naming_factory_in(new, allowed).is_empty());
}

/// Review S-1: other spellings of the same code.
#[test]
fn task_boundary_reads_comments_raw_names_and_raw_byte_strings_as_rust_does() {
    for text in [
        "use/* note */crate::task;\n",
        "use crate::/* note */task;\n",
        "pub use crate::r#task as jobs;\n",
        "let a = br\"x\\\"; use crate::task;\n",
        "let a = cr\"x\\\"; use crate::task;\n",
    ] {
        assert_eq!(naming_task(text), [1], "{text}");
    }
    assert_eq!(
        naming_factory_in(&["slot.rs"], "pub use crate::r#run as jobs;\n"),
        [1]
    );
    let text = "use/* crate::task */std::fs;\nuse crate::r#runner;\n\
                let a = br#\"a \"quoted\" crate::task::x\"#;\n";
    assert!(naming_factory_in(&["slot.rs"], text).is_empty());
}

/// Review S-1: another crate's path (`::std`) as a member of a group, however nested.
#[test]
fn task_boundary_skips_an_external_path_anywhere_in_a_use_tree() {
    for (text, lines) in [
        ("pub use {crate::config, ::std::{fs, io}};\n", vec![]),
        ("pub use {crate::run, ::std::{fs, io}};\n", vec![1]),
        ("use {::std::{fs as f, io::{self}}, crate::run};\n", vec![1]),
        ("use {{::std::fs}, ::run::x};\nuse crate::run;\n", vec![2]),
        ("use ::{std::fs, run};\nuse crate::run;\n", vec![2]),
    ] {
        assert_eq!(naming_factory_in(&["slot.rs"], text), lines, "{text}");
    }
    let file = &["commands", "mod.rs"];
    assert_eq!(
        naming_factory_in(file, "use {::std::{fs, io}, task_status};\n"),
        [1]
    );
}

#[test]
fn task_boundary_flags_a_use_and_a_path() {
    let text =
        "use std::fs;\nuse crate::task::record::Kind;\nfn f() { crate::task::lock::token(); }\n";

    assert_eq!(naming_task(text), [2, 3]);
}

#[test]
fn task_boundary_flags_task_in_a_crate_group() {
    let text =
        "use crate::{disk, kit, seed, task};\nuse crate::{\n    run,\n    task::record,\n};\n";

    assert_eq!(naming_task(text), [1, 2]);
}

#[test]
fn task_boundary_ignores_comments_strings_and_other_paths() {
    let text = "//! Like `crate::task::runlog`, part 3.\n\
                /// See [`crate::task::lock`].\n\
                let x = 1; // crate::task::record\n\
                let s = \"crate::task::x\";\n\
                use crate::{tasks, retask, run::task};\n\
                use crate::shared::task_like;\n\
                use crate::tasks::x;\n";

    assert!(naming_task(text).is_empty(), "{:?}", naming_task(text));
}

#[test]
fn task_boundary_flags_a_task_alias_in_a_crate_group() {
    let text = r"use crate::{config, task as tasks};
use crate::{
    config,
    task as tasks,
};
";

    assert_eq!(naming_task(text), [1, 2]);
}

#[test]
fn task_boundary_ignores_strings_and_comments_over_several_lines() {
    let text = r###"let message = "help:
crate::task::record
";
let raw = r#"a "quoted" crate::task::x
crate::task::y "#;
/* a block comment
   crate::task::z */
let quote = '"';
let lifetime: &'static str = "crate::task::w";
"###;

    assert!(naming_task(text).is_empty(), "{:?}", naming_task(text));
}

#[test]
fn task_boundary_flags_an_import_after_a_closing_string() {
    let text = r###"let raw = r#"a "quoted"
line"#; use crate::task::record;
let s = "x
"; crate::task::lock::token();
"###;

    assert_eq!(naming_task(text), [2, 4]);
}

#[test]
fn task_boundary_leaves_top_level_files_out() {
    let status = src().join("status").join("tasks.rs");
    let text = std::fs::read_to_string(&status).unwrap();

    assert!(
        !naming_task(&text).is_empty(),
        "status/tasks.rs names crate::task"
    );
    assert!(!sandbox_side().contains(&status));
}
