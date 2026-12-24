use std::path::Path;

use app_state::docs::Docs;

const UNSHIPPED: &[&str] = &["/clients/", "/installation/", "/manual/"];

fn links(content: &str) -> impl Iterator<Item = &str> {
    content.split("](").skip(1).filter_map(|rest| rest.split(')').next())
}

#[test]
fn internal_links_resolve() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.cache/docs");
    if !root.is_dir() {
        eprintln!("skipped: {} is missing", root.display());
        return;
    }
    let docs = Docs::new(root);
    let mut broken = Vec::new();
    for entry in docs.list().unwrap() {
        let page = docs.read(&entry.path, None).unwrap();
        for link in links(&page.content).filter(|link| !link.starts_with("http")) {
            let page_link = link.strip_prefix("/zh").unwrap_or(link);
            if !UNSHIPPED.iter().any(|section| page_link.starts_with(section)) && docs.read(link, Some(&page.path)).is_err() {
                broken.push(format!("{}: {link}", page.path));
            }
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}
