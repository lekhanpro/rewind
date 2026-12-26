//! Which programs know which files. To add one, add an entry; the first of a language that works is used.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A language server or a checker.
#[derive(Clone, Debug)]
pub struct Tool {
    pub name: String,
    pub language: String,
    /// For the shell. The first word must be in the PATH, or in the project's own `node_modules` or `.venv`.
    pub command: String,
    /// Endings of file names, with the name the protocol has for the language.
    pub files: Vec<(String, String)>,
    /// More files whose change can cause or solve problems.
    pub also: Vec<String>,
    /// It starts in the folder that holds one of these, the outermost on the way to the file.
    pub roots: Vec<String>,
    /// Without such a folder it is of no use.
    pub needs_root: bool,
    pub kind: Kind,
}

#[derive(Clone, Debug)]
pub enum Kind {
    /// Speaks the language server protocol on its standard input and output.
    Server(Traits),
    /// Runs once for each change and prints problems.
    Checker(Format),
}

/// What is special about a server.
#[derive(Clone, Debug, Default)]
pub struct Traits {
    /// Given at the start and whenever it asks.
    pub settings: Value,
    /// It speaks about files that are not open, too.
    pub whole: bool,
    /// Of the work it reports, only what has one of these in its name can bring problems to light. None for all.
    pub work: Option<Vec<String>>,
    /// Sent after every change to have it run a compiler, which it reports as work.
    pub ask: Option<String>,
    /// It says when it is ready, with `experimental/serverStatus`.
    pub tells: bool,
    /// What it says about a file is worthless when this problem is in it and none of the files are there.
    pub blind: Option<(String, Vec<String>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Of cargo, one JSON object per line.
    Cargo,
    /// `file(line,column): error CODE: text`
    Tsc,
    /// `file:line:column: text`
    Plain,
    /// The command reads lines with lists of files itself, and answers in the plain format.
    Files,
}

impl Tool {
    /// A server without anything special. `files` are endings of file names.
    pub fn server(name: &str, language: &str, command: &str, files: &[&str]) -> Tool {
        let id = language.to_lowercase();
        Tool {
            name: name.into(),
            language: language.into(),
            command: command.into(),
            files: files.iter().map(|f| ((*f).into(), id.clone())).collect(),
            also: vec![],
            roots: vec![],
            needs_root: false,
            kind: Kind::Server(Traits::default()),
        }
    }

    fn checker(name: &str, language: &str, command: &str, files: &[&str], format: Format) -> Tool {
        let kind = Kind::Checker(format);
        Tool {
            kind,
            ..Tool::server(name, language, command, files)
        }
    }

    fn ids(mut self, ids: &[(&str, &str)]) -> Tool {
        self.files = strings(ids);
        self
    }

    fn also(mut self, also: &[&str]) -> Tool {
        self.also = also.iter().map(|s| s.to_string()).collect();
        self
    }

    fn roots(mut self, roots: &[&str]) -> Tool {
        self.roots = roots.iter().map(|s| s.to_string()).collect();
        self.needs_root = true;
        self
    }

    fn with(mut self, traits: Traits) -> Tool {
        self.kind = Kind::Server(traits);
        self
    }

    /// The name of the language in the protocol, if this knows the file.
    pub(crate) fn id(&self, path: &Path) -> Option<&str> {
        let name = path.file_name()?.to_str()?;
        let known = |end: &str| {
            name.strip_suffix(end)
                .is_some_and(|n| n.len() > 1 && n.ends_with('.'))
        };
        let found = self.files.iter().find(|(end, _)| known(end))?;
        Some(&found.1)
    }

    pub(crate) fn cares(&self, path: &Path) -> bool {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        self.id(path).is_some() || self.also.iter().any(|a| a == name)
    }

    /// Where to start for `path`, relative to the project.
    pub(crate) fn root(&self, path: &Path, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
        let mut dirs: Vec<_> = path.ancestors().skip(1).collect();
        dirs.reverse();
        let holds = |dir: &&Path| self.roots.iter().any(|r| exists(&dir.join(r)));
        match dirs.into_iter().find(holds) {
            Some(dir) => Some(dir.into()),
            None if self.needs_root => None,
            None => Some(PathBuf::new()),
        }
    }

    /// The program to look for.
    pub(crate) fn program(&self) -> &str {
        self.command.split_whitespace().next().unwrap_or("")
    }

    /// Whether it must have looked at a file to say something about it.
    pub(crate) fn opens(&self) -> bool {
        matches!(self.kind, Kind::Server(_) | Kind::Checker(Format::Files))
    }

    pub(crate) fn whole(&self) -> bool {
        match &self.kind {
            Kind::Server(t) => t.whole,
            Kind::Checker(f) => *f != Format::Files,
        }
    }
}

fn strings(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    let own = |(a, b): &(&str, &str)| (a.to_string(), b.to_string());
    pairs.iter().map(own).collect()
}

/// Says where files cannot be parsed. Better than nothing, and every machine has it.
const PYTHON: &str = r#"python3 -I -c '
import json, sys
for line in sys.stdin:
    for path in json.loads(line):
        try:
            with open(path, "rb") as f: compile(f.read(), path, "exec", dont_inherit=True)
        except OSError: pass
        except SyntaxError as e: print("%s:%d:%d: error: %s" % (path, e.lineno or 1, e.offset or 1, e.msg))
        except ValueError as e: print("%s:1:1: error: %s" % (path, e))
    print("@@done 0", flush=True)
' 2>/dev/null"#;

pub(crate) fn tools() -> Vec<Tool> {
    let web = [
        ("ts", "typescript"),
        ("mts", "typescript"),
        ("cts", "typescript"),
        ("tsx", "typescriptreact"),
        ("js", "javascript"),
        ("mjs", "javascript"),
        ("cjs", "javascript"),
        ("jsx", "javascriptreact"),
    ];
    let web_also = ["tsconfig.json", "jsconfig.json", "package.json"];
    let c = [
        ("c", "c"),
        ("h", "c"),
        ("cc", "cpp"),
        ("cpp", "cpp"),
        ("cxx", "cpp"),
        ("hh", "cpp"),
        ("hpp", "cpp"),
        ("hxx", "cpp"),
        ("m", "objective-c"),
        ("mm", "objective-cpp"),
    ];
    let compiles = [
        "compile_commands.json",
        "build/compile_commands.json",
        "compile_flags.txt",
        ".clangd",
    ];
    // Fewer rules than its own default, which has something to say about most code. The project's settings win.
    let pyright = |name: &str| {
        let analysis = json!({"typeCheckingMode": "standard", "diagnosticMode": "openFilesOnly"});
        Traits {
            settings: json!({name: {"analysis": analysis}, "python": {"analysis": analysis}}),
            ..Traits::default()
        }
    };
    let py = ["py", "pyi"];
    let py_also = ["pyproject.toml", "pyrightconfig.json", "ruff.toml"];
    let analyzer = json!({
        // It is asked to check after every change instead.
        "checkOnSave": false,
        "check": {"workspace": true},
        // Takes memory, and makes only the first completion quicker.
        "cachePriming": {"enable": false},
    });
    vec![
        Tool::server("rust-analyzer", "Rust", "rust-analyzer", &["rs"])
            .also(&["Cargo.toml", "Cargo.lock"])
            .roots(&["Cargo.toml"])
            .with(Traits {
                settings: json!({"rust-analyzer": analyzer}),
                whole: true,
                work: Some(vec!["flycheck".into()]),
                ask: Some("rust-analyzer/runFlycheck".into()),
                tells: true,
                blind: None,
            }),
        Tool::checker(
            "cargo check",
            "Rust",
            "cargo check --workspace --all-targets --keep-going --message-format json --quiet",
            &["rs"],
            Format::Cargo,
        )
        .also(&["Cargo.toml", "Cargo.lock"])
        .roots(&["Cargo.toml"]),
        Tool::server("vtsls", "TypeScript", "vtsls --stdio", &[])
            .ids(&web)
            .also(&web_also),
        Tool::server(
            "typescript-language-server",
            "TypeScript",
            "typescript-language-server --stdio",
            &[],
        )
        .ids(&web)
        .also(&web_also),
        Tool::checker(
            "tsc",
            "TypeScript",
            "tsc --noEmit --pretty false --incremental --tsBuildInfoFile /tmp/tsbuildinfo",
            &[],
            Format::Tsc,
        )
        .ids(&web)
        .also(&web_also)
        .roots(&["tsconfig.json"]),
        Tool::server(
            "basedpyright",
            "Python",
            "basedpyright-langserver --stdio",
            &py,
        )
        .also(&py_also)
        .with(pyright("basedpyright")),
        Tool::server("pyright", "Python", "pyright-langserver --stdio", &py)
            .also(&py_also)
            .with(pyright("pyright")),
        Tool::server("ruff", "Python", "ruff server", &py).also(&py_also),
        Tool::checker(
            "python3, syntax only",
            "Python",
            PYTHON,
            &["py"],
            Format::Files,
        ),
        Tool::server("gopls", "Go", "gopls", &["go"])
            .also(&["go.mod", "go.sum", "go.work"])
            .roots(&["go.work", "go.mod"])
            .with(Traits {
                whole: true,
                ..Traits::default()
            }),
        Tool::checker("go vet", "Go", "go vet ./...", &["go"], Format::Plain)
            .also(&["go.mod", "go.sum", "go.work"])
            .roots(&["go.work", "go.mod"]),
        Tool::server(
            "clangd",
            "C and C++",
            "clangd --background-index=false --log=error",
            &[],
        )
        .ids(&c)
        .also(&["compile_commands.json", "compile_flags.txt", ".clangd"])
        .with(Traits {
            work: Some(vec![]),
            blind: Some((
                "pp_file_not_found".into(),
                compiles.iter().map(|s| s.to_string()).collect(),
            )),
            ..Traits::default()
        }),
        Tool::server("zls", "Zig", "zls", &["zig"]),
        Tool::server(
            "lua-language-server",
            "Lua",
            "lua-language-server",
            &["lua"],
        ),
        Tool::server("dart", "Dart", "dart language-server", &["dart"]),
        Tool::server("ocamllsp", "OCaml", "ocamllsp", &["ml", "mli"]),
        Tool::server("sourcekit-lsp", "Swift", "sourcekit-lsp", &["swift"]),
        Tool::server(
            "haskell-language-server",
            "Haskell",
            "haskell-language-server-wrapper --lsp",
            &["hs"],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_find_their_tools() {
        let tools = tools();
        let first = |path: &str| {
            let tool = tools.iter().find(|t| t.id(Path::new(path)).is_some())?;
            Some((tool.name.as_str(), tool.id(Path::new(path))?))
        };
        assert_eq!(first("a/b.rs"), Some(("rust-analyzer", "rust")));
        assert_eq!(first("a.d.tsx"), Some(("vtsls", "typescriptreact")));
        assert_eq!(first("x.hpp"), Some(("clangd", "cpp")));
        assert_eq!(first("x.py"), Some(("basedpyright", "python")));
        for none in ["Makefile", "rs", ".rs", "a.rsx", "a.md", ""] {
            assert_eq!(first(none), None, "{none}");
        }
        assert!(tools[0].cares(Path::new("sub/Cargo.toml")));
    }

    #[test]
    fn the_outermost_root_wins() {
        let tools = tools();
        let there = ["ws/Cargo.toml", "ws/in/Cargo.toml"];
        let exists = |p: &Path| there.iter().any(|t| p == Path::new(t));
        let root = |p: &str| tools[0].root(Path::new(p), exists);
        assert_eq!(root("ws/in/src/a.rs"), Some("ws".into()));
        assert_eq!(root("other/a.rs"), None);
        let clangd = tools.iter().find(|t| t.name == "clangd").unwrap();
        assert_eq!(clangd.root(Path::new("x/a.c"), exists), Some("".into()));
    }
}
