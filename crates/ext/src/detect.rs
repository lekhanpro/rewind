//! Guessing how a project checks and formats its code, from the files at its top. Nothing is run here. The commands
//! come from the project, so run them in the sandbox only.

use crate::hooks::quote;
use crate::places::{Origin, Places};
use crate::read::{self, list};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// A shell line for the project folder. Exit code 0 means passed.
    pub line: String,
    /// The file that suggests it.
    pub from: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Formatter {
    /// A shell line that takes files at its end.
    pub line: String,
    /// Endings it is for, without the dot.
    pub endings: &'static [&'static str],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Detected {
    /// Best guess first.
    pub checks: Vec<Check>,
    pub formatters: Vec<Formatter>,
}

impl Detected {
    pub fn check(&self) -> Option<&str> {
        self.checks.first().map(|c| c.line.as_str())
    }

    /// Lines that format just these files, given relative to the project.
    pub fn format(&self, files: &[PathBuf]) -> Vec<String> {
        let lines = self.formatters.iter().map(|f| {
            let mine = files.iter().filter(|p| {
                let end = p.extension().map(|e| e.to_string_lossy());
                end.is_some_and(|e| f.endings.contains(&&*e))
            });
            // Never an option, whatever the file is called.
            let mine: Vec<String> = mine
                .map(|p| quote(&format!("./{}", p.to_string_lossy())))
                .collect();
            (&f.line, mine)
        });
        let lines = lines.filter(|(_, files)| !files.is_empty());
        lines
            .flat_map(|(line, files)| {
                let parts = files.chunks(200).map(|c| format!("{line} {}", c.join(" ")));
                parts.collect::<Vec<_>>()
            })
            .collect()
    }
}

const WEB: &[&str] = &[
    "js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts", "json", "css", "scss", "html", "vue",
    "svelte", "md", "yaml", "yml",
];
const BIOME: &[&str] = &[
    "js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts", "json", "css",
];

struct Dir<'a> {
    path: PathBuf,
    fence: Option<&'a Path>,
}

impl Dir<'_> {
    fn has(&self, name: &str) -> bool {
        self.path.join(name).is_file()
    }
    fn first<'n>(&self, names: &[&'n str]) -> Option<&'n str> {
        names.iter().copied().find(|n| self.has(n))
    }
    fn text(&self, name: &str) -> String {
        let text = read::text(&self.path.join(name), self.fence, 256 * 1024);
        text.ok().flatten().map_or(String::new(), |t| t.text)
    }
    fn ends(&self, end: &str) -> bool {
        list(&self.path, self.fence)
            .iter()
            .any(|p| p.extension().is_some_and(|e| e == end))
    }
}

pub(crate) fn detect(places: &Places) -> Detected {
    let dir = |path: PathBuf| Dir {
        path,
        fence: places.fence(Origin::Project),
    };
    let mut out = at(&dir(places.project.clone()));
    if out.checks.is_empty() {
        // The code may lie one folder down.
        for path in list(&places.project, places.fence(Origin::Project))
            .into_iter()
            .take(60)
        {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            if !path.is_dir()
                || matches!(
                    &*name,
                    "node_modules" | "target" | "vendor" | "dist" | "build"
                )
            {
                continue;
            }
            for check in at(&dir(path)).checks.into_iter().take(1) {
                out.checks.push(Check {
                    line: format!("cd {} && {}", quote(&format!("./{name}")), check.line),
                    from: format!("{}/{}", read::line(&name, 100), check.from),
                });
            }
            if out.checks.len() >= 5 {
                break;
            }
        }
    }
    out
}

fn at(d: &Dir) -> Detected {
    let mut out = Detected::default();
    let mut check = |line: &str, from: &str| {
        out.checks.push(Check {
            line: line.into(),
            from: from.into(),
        })
    };
    let mut formats: Vec<(String, &'static [&'static str])> = vec![];

    // A target made for this is the project's own answer.
    if let Some(file) = d.first(&["justfile", "Justfile", ".justfile"]) {
        let text = d.text(file);
        for t in ["check", "test"]
            .into_iter()
            .filter(|t| target(&text, t, true))
            .take(1)
        {
            check(&format!("just {t}"), file);
        }
    }
    if let Some(file) = d.first(&["GNUmakefile", "makefile", "Makefile"]) {
        let text = d.text(file);
        for t in ["check", "test"]
            .into_iter()
            .filter(|t| target(&text, t, false))
            .take(1)
        {
            check(&format!("make {t}"), file);
        }
    }
    if d.has("Cargo.toml") {
        check("cargo test", "Cargo.toml");
        let text = d.text("Cargo.toml");
        let years = ["2015", "2018", "2021", "2024"];
        let year = text
            .lines()
            .filter(|l| l.trim_start().starts_with("edition"));
        let year = year
            .flat_map(|l| years.into_iter().find(|y| l.contains(y)))
            .next();
        formats.push((
            format!("rustfmt --edition {}", year.unwrap_or("2024")),
            &["rs"],
        ));
    }
    if d.has("go.mod") {
        check("go test ./...", "go.mod");
        formats.push(("gofmt -w".into(), &["go"]));
    }
    if d.has("package.json") {
        node(d, &mut check, &mut formats);
    } else if let Some(file) = d.first(&["deno.json", "deno.jsonc"]) {
        check("deno test", file);
        formats.push(("deno fmt".into(), &["js", "jsx", "ts", "tsx", "json", "md"]));
    }
    python(d, &mut check, &mut formats);
    for (file, line) in [
        ("gradlew", "./gradlew test"),
        ("mvnw", "./mvnw -q test"),
        ("pom.xml", "mvn -q test"),
        ("mix.exs", "mix test"),
        ("pubspec.yaml", "dart test"),
        ("Package.swift", "swift test"),
        ("build.zig", "zig build test"),
        ("dune-project", "dune test"),
        ("stack.yaml", "stack test"),
        (".rspec", "bundle exec rspec"),
        ("phpunit.xml", "vendor/bin/phpunit"),
        ("phpunit.xml.dist", "vendor/bin/phpunit"),
    ] {
        if d.has(file) && !(file == "pom.xml" && d.has("mvnw")) {
            check(line, file);
        }
    }
    if d.has("Gemfile") && d.has("Rakefile") && !d.has(".rspec") {
        check("bundle exec rake test", "Rakefile");
    }
    if d.has("CMakeLists.txt") {
        check(
            "cmake -S . -B build && cmake --build build && ctest --test-dir build --output-on-failure",
            "CMakeLists.txt",
        );
    }
    if d.ends("sln") || d.ends("csproj") {
        check("dotnet test", "*.sln");
    }
    for (file, line, ends) in [
        (
            ".clang-format",
            "clang-format -i",
            &["c", "h", "cc", "cpp", "cxx", "hh", "hpp"][..],
        ),
        ("mix.exs", "mix format", &["ex", "exs"]),
        ("build.zig", "zig fmt", &["zig"]),
        ("pubspec.yaml", "dart format", &["dart"]),
        ("stylua.toml", "stylua", &["lua"]),
        (".stylua.toml", "stylua", &["lua"]),
    ] {
        if d.has(file) {
            formats.push((line.into(), ends));
        }
    }
    out.formatters = formats
        .into_iter()
        .map(|(line, endings)| Formatter { line, endings })
        .collect();
    out
}

fn node(
    d: &Dir,
    check: &mut impl FnMut(&str, &str),
    formats: &mut Vec<(String, &'static [&'static str])>,
) {
    let json: Value = serde_json::from_str(&d.text("package.json")).unwrap_or_default();
    let named = json["packageManager"]
        .as_str()
        .and_then(|p| p.split('@').next());
    let known = named.and_then(|n| ["npm", "pnpm", "yarn", "bun"].into_iter().find(|k| *k == n));
    let locks = [
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
    ];
    let by_lock = locks.into_iter().find(|(f, _)| d.has(f)).map(|l| l.1);
    let tool = known.or(by_lock).unwrap_or("npm");
    for name in ["check", "test", "typecheck", "lint"] {
        let script = json["scripts"][name].as_str().unwrap_or("").trim();
        // The one that npm init writes, and ones that never end.
        let real = !script.is_empty()
            && !script.contains("no test specified")
            && !script.contains("--watch");
        // Some checks also rewrite files.
        if real && !script.contains("--write") && !script.contains("--fix") {
            check(&format!("{tool} run {name}"), "package.json");
        }
    }
    let uses = |name: &str| {
        ["devDependencies", "dependencies"]
            .iter()
            .any(|k| !json[*k][name].is_null())
    };
    let run = match tool {
        "pnpm" => "pnpm exec",
        "yarn" => "yarn run",
        "bun" => "bunx --no-install",
        _ => "npx --no-install",
    };
    if uses("@biomejs/biome") {
        formats.push((format!("{run} biome format --write"), BIOME));
    } else if uses("prettier") {
        formats.push((format!("{run} prettier --write --ignore-unknown"), WEB));
    }
}

fn python(
    d: &Dir,
    check: &mut impl FnMut(&str, &str),
    formats: &mut Vec<(String, &'static [&'static str])>,
) {
    let files = [
        "pyproject.toml",
        "setup.cfg",
        "tox.ini",
        "pytest.ini",
        "setup.py",
        "requirements.txt",
    ];
    let Some(from) = d.first(&files) else {
        return;
    };
    let settings: String = files[..4].iter().map(|f| d.text(f)).collect();
    let run = [
        ("uv.lock", "uv run "),
        ("poetry.lock", "poetry run "),
        ("pdm.lock", "pdm run "),
    ];
    let run = run.into_iter().find(|(f, _)| d.has(f)).map_or("", |r| r.1);
    let pytest = settings.contains("pytest") || d.has("conftest.py") || d.has("tests/conftest.py");
    let needs = ["requirements.txt", "requirements-dev.txt"];
    if pytest || needs.iter().any(|f| d.text(f).contains("pytest")) {
        check(&format!("{run}pytest"), from);
    } else if d.path.join("tests").is_dir() || d.path.join("test").is_dir() {
        check(&format!("{run}python -m unittest discover"), from);
    }
    if settings.contains("[tool.ruff") || d.first(&["ruff.toml", ".ruff.toml"]).is_some() {
        formats.push((format!("{run}ruff format"), &["py", "pyi"]));
    } else if settings.contains("[tool.black") {
        formats.push((format!("{run}black -q"), &["py", "pyi"]));
    }
}

/// Whether a makefile or justfile has a target that can be run without arguments.
fn target(text: &str, name: &str, just: bool) -> bool {
    text.lines().any(|line| {
        let line = if just {
            line.trim_start_matches('@')
        } else {
            line
        };
        let Some((head, after)) = line.split_once(':') else {
            return false;
        };
        !after.starts_with('=')
            && !line.starts_with(['\t', ' ', '#', '.'])
            && head.split_whitespace().any(|w| w == name)
            && (!just || head.trim() == name)
    })
}
