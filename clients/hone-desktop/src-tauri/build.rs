//! Builds ../dist: the app's own pages plus the website's dashboard page, so both show the same page.
use std::{fs, path::Path};

fn main() {
    let (web, src, dist) = (Path::new("../../../website"), Path::new("../src"), Path::new("../dist"));
    let read = |p: &Path| {
        println!("cargo:rerun-if-changed={}", p.display());
        fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    };
    let swap = |s: String, from: &str, to: &str| {
        assert_eq!(s.matches(from).count(), 1, "website/dashboard.html changed: expected one {from}");
        s.replace(from, to)
    };
    fs::create_dir_all(dist.join("assets")).unwrap();

    let page = read(&web.join("dashboard.html"));
    let page = swap(page, r#"<script src="/nav.js"></script>"#, r#"<script src="/app.js"></script>"#);
    let page = swap(page, r#"href="/run-a-node""#, r#"href="/computer.html""#);
    fs::write(dist.join("dashboard.html"), page).unwrap();
    for f in ["dashboard-strings.js", "assets/site.css", "assets/hone-mark.svg"] {
        fs::write(dist.join(f), read(&web.join(f))).unwrap();
    }
    println!("cargo:rerun-if-changed={}", web.join("favicon-32.png").display());
    fs::copy(web.join("favicon-32.png"), dist.join("favicon-32.png")).unwrap();
    for f in ["index.html", "computer.html", "app.js"] {
        fs::write(dist.join(f), read(&src.join(f))).unwrap();
    }
    tauri_build::build()
}
