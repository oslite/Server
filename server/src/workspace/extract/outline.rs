use std::collections::BTreeMap;

pub enum Outcome {
    Read(String),
    Skipped(String),
}

pub struct Entry {
    pub path: String,
    pub outcome: Outcome,
}

pub struct SkippedFolder {
    pub path: String,
    pub reason: &'static str,
    pub files: usize,
}

pub struct Budget {
    pub total_chars: usize,
    pub file_chars: usize,
    pub tree_lines: usize,
}

const KEY_FILES: &[&str] = &[
    "readme",
    "readme.md",
    "readme.txt",
    "package.json",
    "cargo.toml",
    "pyproject.toml",
    "requirements.txt",
    "setup.py",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "composer.json",
    "gemfile",
    "dockerfile",
    "docker-compose.yml",
    "makefile",
    "tsconfig.json",
    "vite.config.ts",
    "default.project.json",
];

fn priority(path: &str) -> (u8, usize, String) {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let rank = if KEY_FILES.contains(&name) {
        0
    } else if name.ends_with(".lock")
        || name == "package-lock.json"
        || name.ends_with(".min.js")
        || name.ends_with(".map")
    {
        3
    } else if lower.contains("/test") || lower.contains("/spec") || lower.contains("fixtures/") {
        2
    } else {
        1
    };
    (rank, path.matches('/').count(), lower)
}

#[derive(Default)]
struct Node {
    folders: BTreeMap<String, Node>,
    files: BTreeMap<String, Option<String>>,
}

impl Node {
    fn insert(&mut self, path: &str, note: Option<String>) {
        let mut node = self;
        let mut parts = path.split('/').filter(|part| !part.is_empty()).peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                node.files.insert(part.to_string(), note);
                return;
            }
            node = node.folders.entry(part.to_string()).or_default();
        }
    }

    fn folder(&mut self, path: &str) -> &mut Node {
        let mut node = self;
        for part in path.split('/').filter(|part| !part.is_empty()) {
            node = node.folders.entry(part.to_string()).or_default();
        }
        node
    }

    fn render(&self, depth: usize, lines: &mut Vec<String>, limit: usize, hidden: &mut usize) {
        let indent = "  ".repeat(depth);
        for (name, child) in &self.folders {
            if lines.len() >= limit {
                *hidden += 1 + child.count();
                continue;
            }
            lines.push(format!("{indent}{name}/"));
            child.render(depth + 1, lines, limit, hidden);
        }
        for (name, note) in &self.files {
            if lines.len() >= limit {
                *hidden += 1;
                continue;
            }
            match note {
                Some(note) => lines.push(format!("{indent}{name}  [{note}]")),
                None => lines.push(format!("{indent}{name}")),
            }
        }
    }

    fn count(&self) -> usize {
        self.files.len()
            + self
                .folders
                .values()
                .map(|child| 1 + child.count())
                .sum::<usize>()
    }
}

fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        format!("1 {word}")
    } else {
        format!("{count} {word}s")
    }
}

pub fn render(
    archive: &str,
    mut entries: Vec<Entry>,
    skipped_folders: &[SkippedFolder],
    budget: &Budget,
) -> String {
    entries.sort_by_cached_key(|entry| priority(&entry.path));
    let mut used = 0usize;
    let mut sections: Vec<String> = Vec::new();
    let mut notes: Vec<(String, Option<String>)> = Vec::new();
    let mut included = 0usize;
    for entry in entries {
        match entry.outcome {
            Outcome::Skipped(reason) => notes.push((entry.path, Some(reason))),
            Outcome::Read(text) if used >= budget.total_chars => {
                notes.push((
                    entry.path,
                    Some(format!(
                        "not included: archive text limit reached ({} characters)",
                        text.chars().count()
                    )),
                ));
            }
            Outcome::Read(text) => {
                let allowed = budget.file_chars.min(budget.total_chars - used);
                let total = text.chars().count();
                let mut body: String = text.chars().take(allowed).collect();
                if total > allowed {
                    body.push_str(&format!("\n[Only the first {allowed} of {total} characters of this file are included.]"));
                }
                used += total.min(allowed);
                included += 1;
                sections.push(format!("===== {} =====\n{}", entry.path, body.trim_end()));
                notes.push((
                    entry.path,
                    if total > allowed {
                        Some("partly included".to_string())
                    } else {
                        None
                    },
                ));
            }
        }
    }

    let mut tree = Node::default();
    let not_read = notes
        .iter()
        .filter(|(_, note)| {
            note.as_deref()
                .is_some_and(|note| note != "partly included")
        })
        .count();
    for (path, note) in notes {
        tree.insert(&path, note);
    }
    let mut skipped_files = 0;
    for folder in skipped_folders {
        skipped_files += folder.files;
        tree.folder(&folder.path).files.insert(
            "…".to_string(),
            Some(format!(
                "{} not read: {}",
                plural(folder.files, "file"),
                folder.reason
            )),
        );
    }
    let mut lines = Vec::new();
    let mut hidden = 0;
    tree.render(0, &mut lines, budget.tree_lines, &mut hidden);
    if hidden > 0 {
        let noun = if hidden == 1 { "entry" } else { "entries" };
        lines.push(format!("… and {hidden} more {noun} not shown"));
    }

    let mut out = format!(
        "Archive: {archive}\n{} included below. {} not read (binary, unsupported, too large or skipped). Files are listed with their full paths inside the archive.\n\nStructure:\n{}\n",
        plural(included, "file"),
        plural(not_read + skipped_files, "file"),
        lines.join("\n")
    );
    for section in sections {
        out.push('\n');
        out.push_str(&section);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &str, text: &str) -> Entry {
        Entry {
            path: path.into(),
            outcome: Outcome::Read(text.into()),
        }
    }

    #[test]
    fn renders_structure_and_orders_key_files_first() {
        let entries = vec![
            read("app/src/main.rs", "fn main() {}"),
            read("app/Cargo.toml", "[package]"),
            Entry {
                path: "app/logo.png".into(),
                outcome: Outcome::Skipped("binary".into()),
            },
            read("app/src/util/mod.rs", "pub fn x() {}"),
        ];
        let folders = [SkippedFolder {
            path: "app/target".into(),
            reason: "build output",
            files: 120,
        }];
        let out = render(
            "app.zip",
            entries,
            &folders,
            &Budget {
                total_chars: 1000,
                file_chars: 1000,
                tree_lines: 100,
            },
        );
        assert!(out.starts_with("Archive: app.zip\n3 files included below. 121 files not read"));
        assert!(out.contains("Structure:\napp/\n  src/\n    util/\n      mod.rs\n    main.rs\n  target/\n    …  [120 files not read: build output]\n  Cargo.toml\n  logo.png  [binary]\n"));
        let cargo = out.find("===== app/Cargo.toml =====").unwrap();
        let main = out.find("===== app/src/main.rs =====").unwrap();
        let util = out.find("===== app/src/util/mod.rs =====").unwrap();
        assert!(cargo < main && main < util);
    }

    #[test]
    fn enforces_file_and_total_budgets() {
        let entries = vec![
            read("a.txt", &"a".repeat(50)),
            read("b.txt", &"b".repeat(50)),
            read("c.txt", "c"),
        ];
        let out = render(
            "x.zip",
            entries,
            &[],
            &Budget {
                total_chars: 60,
                file_chars: 40,
                tree_lines: 100,
            },
        );
        assert!(out.contains("[Only the first 40 of 50 characters of this file are included.]"));
        assert!(out.contains(&format!(
            "===== b.txt =====\n{}\n[Only the first 20 of 50",
            "b".repeat(20)
        )));
        assert!(out.contains("c.txt  [not included: archive text limit reached (1 characters)]"));
        assert!(out.contains("2 files included below. 1 file not read"));
    }

    #[test]
    fn caps_tree_lines() {
        let entries = (0..10)
            .map(|index| read(&format!("f{index}.txt"), "x"))
            .collect();
        let out = render(
            "x.zip",
            entries,
            &[],
            &Budget {
                total_chars: 100,
                file_chars: 100,
                tree_lines: 3,
            },
        );
        assert!(out.contains("f0.txt\nf1.txt\nf2.txt\n… and 7 more entries not shown"));
    }
}
