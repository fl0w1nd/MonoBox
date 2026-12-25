use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{Error, ErrorKind};

const SITE: &str = "https://sing-box.sagernet.org";
const SITE_ROOT: &str = "sing-box";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Docs {
    root: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    En,
    Zh,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = Document)]
pub struct Entry {
    pub path: String,
    pub language: Option<Language>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DocumentLine)]
pub struct Match {
    pub path: String,
    pub line: usize,
    pub text: String,
}

impl Docs {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn list(&self) -> Result<Vec<Entry>, Error> {
        self.paths()?
            .into_iter()
            .map(|path| {
                let title = title(&self.content(&path)?);
                Ok(Entry { language: language(&path), title, path })
            })
            .collect()
    }

    pub fn read(&self, target: &str, from: Option<&str>) -> Result<Page, Error> {
        let paths = self.paths()?;
        let path = resolve(&paths, target, from).or_else(|| resolve(&paths, &format!("/{target}"), None)).ok_or_else(|| Error::new(ErrorKind::FileNotFound, target))?;
        Ok(Page { content: self.content(&path)?, path })
    }

    pub fn search(&self, query: &str, only: Option<Language>) -> Result<Vec<Match>, Error> {
        let query = query.trim().to_lowercase();
        let mut matches = Vec::new();
        if query.is_empty() {
            return Ok(matches);
        }
        for path in self.paths()? {
            if only.is_some() && language(&path).is_some_and(|language| Some(language) != only) {
                continue;
            }
            let content = self.content(&path)?;
            matches.extend(content.lines().enumerate().filter(|(_, line)| line.to_lowercase().contains(&query)).map(|(index, line)| Match {
                path: path.clone(),
                line: index + 1,
                text: line.trim().to_owned(),
            }));
        }
        Ok(matches)
    }

    fn content(&self, path: &str) -> Result<String, Error> {
        let file = self.root.join(path);
        std::fs::read_to_string(&file).map_err(|e| Error::io(&file, &e))
    }

    fn paths(&self) -> Result<BTreeSet<String>, Error> {
        let mut paths = BTreeSet::new();
        collect(&self.root, "", &mut paths)?;
        Ok(paths)
    }
}

fn collect(dir: &Path, prefix: &str, paths: &mut BTreeSet<String>) -> Result<(), Error> {
    let failed = |e: std::io::Error| Error::io(dir, &e);
    for entry in std::fs::read_dir(dir).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type().map_err(failed)?;
        if kind.is_dir() {
            collect(&entry.path(), &format!("{prefix}{name}/"), paths)?;
        } else if kind.is_file() && name.ends_with(".md") {
            paths.insert(format!("{prefix}{name}"));
        }
    }
    Ok(())
}

fn language(path: &str) -> Option<Language> {
    path.strip_prefix(SITE_ROOT)?;
    Some(if path.ends_with(".zh.md") { Language::Zh } else { Language::En })
}

fn title(content: &str) -> Option<String> {
    content.lines().take_while(|line| !line.starts_with("```")).find_map(|line| line.strip_prefix("# ")).map(|title| title.trim().to_owned())
}

fn resolve(paths: &BTreeSet<String>, target: &str, from: Option<&str>) -> Option<String> {
    let target = target.split(['#', '?']).next().unwrap_or_default();
    let target = target.strip_prefix(SITE).unwrap_or(target);
    if target.is_empty() {
        return from.filter(|from| paths.contains(*from)).map(str::to_owned);
    }
    if paths.contains(target) {
        return Some(target.to_owned());
    }
    if let Some(absolute) = target.strip_prefix('/') {
        return match absolute.strip_prefix("zh/") {
            Some(page) => page_file(paths, &join("", page), Language::Zh),
            None => page_file(paths, &join("", absolute), Language::En),
        };
    }
    let from = from?;
    let folder = |file: &str| file.rsplit_once('/').map_or(String::new(), |(folder, _)| folder.to_owned());
    if target.ends_with(".md") {
        return Some(join(&folder(from), target)).filter(|path| paths.contains(path));
    }
    let language = language(from)?;
    let page = from.strip_prefix(SITE_ROOT)?.trim_end_matches(".md").trim_end_matches(".zh");
    let url = page.strip_suffix("/index").unwrap_or(page);
    page_file(paths, &join(url, target), language).or_else(|| page_file(paths, &join(&folder(page), target), language))
}

fn page_file(paths: &BTreeSet<String>, page: &str, language: Language) -> Option<String> {
    let suffixes: &[&str] = match language {
        Language::En => &[".md"],
        Language::Zh => &[".zh.md", ".md"],
    };
    suffixes
        .iter()
        .flat_map(|suffix| [format!("{SITE_ROOT}/{page}{suffix}"), format!("{SITE_ROOT}/{page}/index{suffix}")])
        .find(|path| paths.contains(path))
}

fn join(base: &str, target: &str) -> String {
    let mut parts = Vec::new();
    for part in base.split('/').chain(target.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    const TUN: &str = "sing-box/configuration/inbound/tun.md";
    const TUN_ZH: &str = "sing-box/configuration/inbound/tun.zh.md";
    const INBOUND_ZH: &str = "sing-box/configuration/inbound/index.zh.md";
    const MIGRATION: &str = "sing-box/migration.md";
    const MIGRATION_ZH: &str = "sing-box/migration.zh.md";
    const ENGLISH_ONLY: &str = "sing-box/configuration/dns/index.md";
    const GUIDE: &str = "monobox/guide.md";

    fn docs() -> (tempfile::TempDir, Docs) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("docs");
        for (path, content) in [
            (TUN, "---\nicon: x\n---\n\n# Tun\n\nauto_route\n"),
            (TUN_ZH, "### 结构\n\n```bash\n# comment\n```\n\n自动路由 Auto_Route\n"),
            (INBOUND_ZH, "# 入站\n"),
            (MIGRATION, "# Migration\n"),
            (MIGRATION_ZH, "# 迁移指南\n"),
            (ENGLISH_ONLY, "# DNS\n"),
            (GUIDE, "# 指南\n\nauto_route\n"),
            ("sing-box/LICENSE", "auto_route\n"),
        ] {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, content).unwrap();
        }
        std::fs::write(dir.path().join("secret.md"), "secret").unwrap();
        (dir, Docs::new(root))
    }

    #[test]
    fn list_has_the_markdown_files_with_language_and_title() {
        let (_dir, docs) = docs();
        let entries = docs.list().unwrap();
        let paths: Vec<_> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, [GUIDE, ENGLISH_ONLY, INBOUND_ZH, TUN, TUN_ZH, MIGRATION, MIGRATION_ZH]);
        let entry = |path: &str| entries.iter().find(|e| e.path == path).unwrap();
        assert_eq!((entry(TUN).language, entry(TUN).title.as_deref()), (Some(Language::En), Some("Tun")));
        assert_eq!((entry(TUN_ZH).language, entry(TUN_ZH).title.as_deref()), (Some(Language::Zh), None));
        assert_eq!((entry(GUIDE).language, entry(GUIDE).title.as_deref()), (None, Some("指南")));
    }

    #[test]
    fn read_resolves_site_links() {
        let (_dir, docs) = docs();
        for (target, from, path) in [
            (TUN, None, TUN),
            ("/configuration/inbound/tun/", None, TUN),
            ("/configuration/inbound/tun", None, TUN),
            ("/configuration/inbound/tun/#auto_route", None, TUN),
            ("/zh/configuration/inbound/tun/", None, TUN_ZH),
            ("/zh/configuration/inbound", None, INBOUND_ZH),
            ("https://sing-box.sagernet.org/zh/migration/#x", None, MIGRATION_ZH),
            ("/migration/", Some(TUN_ZH), MIGRATION),
            ("/zh/configuration/dns/", None, ENGLISH_ONLY),
            ("./tun/", Some(INBOUND_ZH), TUN_ZH),
            ("../tun", Some(TUN), TUN),
            ("./tun/", Some(TUN_ZH), TUN_ZH),
            ("../../../migration/", Some(TUN_ZH), MIGRATION_ZH),
            ("#auto_route", Some(TUN_ZH), TUN_ZH),
            ("../sing-box/migration.zh.md", Some(GUIDE), MIGRATION_ZH),
            ("zh/configuration/inbound/tun/", None, TUN_ZH),
            ("configuration/inbound/tun/", Some(INBOUND_ZH), TUN),
        ] {
            assert_eq!(docs.read(target, from).map(|page| page.path).as_deref(), Ok(path), "{target} from {from:?}");
        }
    }

    #[test]
    fn read_stays_inside_the_listed_files() {
        let (dir, docs) = docs();
        let absolute = dir.path().join("secret.md").display().to_string();
        for (target, from) in [
            ("", None),
            ("../secret.md", None),
            ("../../secret.md", Some(GUIDE)),
            ("/../secret.md", None),
            ("..\\secret.md", Some(GUIDE)),
            (absolute.as_str(), None),
            ("sing-box/LICENSE", None),
            ("sing-box/configuration", None),
            ("./tun/", None),
            ("#x", Some("../secret.md")),
            ("/configuration/missing/", None),
        ] {
            assert_eq!(docs.read(target, from).unwrap_err().kind(), &ErrorKind::FileNotFound, "{target} from {from:?}");
        }
    }

    #[test]
    fn search_ignores_case_and_filters_by_language() {
        let (_dir, docs) = docs();
        let found = |query: &str, language| -> Vec<(String, usize)> {
            docs.search(query, language).unwrap().into_iter().map(|m| (m.path, m.line)).collect()
        };
        let (guide, en, zh) = ((GUIDE.to_owned(), 3), (TUN.to_owned(), 7), (TUN_ZH.to_owned(), 7));
        assert_eq!(found("AUTO_route", None), [guide.clone(), en.clone(), zh.clone()]);
        assert_eq!(found("auto_route", Some(Language::En)), [guide.clone(), en]);
        assert_eq!(found("自动路由", Some(Language::Zh)), [zh]);
        assert!(found(" ", None).is_empty());
        assert!(found("secret", None).is_empty());
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        let docs = Docs::new(PathBuf::from("missing"));
        assert_eq!(docs.list().unwrap_err().kind(), &ErrorKind::FileNotFound);
    }
}
