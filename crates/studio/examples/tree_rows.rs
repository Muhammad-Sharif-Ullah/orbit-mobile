//! Prints the Inspector's rows and missing labels for a saved screen (uiautomator-style XML,
//! as `orbit inspect` and the iOS helper write it): `cargo run -p orbit-studio --example tree_rows -- FILE.xml`.

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: tree_rows FILE.xml");
        std::process::exit(2);
    };
    let xml = match std::fs::read_to_string(&path) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("{path}: {e}");
            std::process::exit(1);
        }
    };
    let h = match orbit_core::uix::parse(&xml, None) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("{path}: {e}");
            std::process::exit(1);
        }
    };
    let rows = orbit_studio::tree::TreeState::default().rows(&h);
    println!("{} elements, {} rows", h.nodes.len(), rows.len());
    for r in &rows {
        println!(
            "{}{} {}",
            "  ".repeat(usize::from(r.depth)),
            if r.has_children { if r.open { "▾" } else { "▸" } } else { " " },
            r.label
        );
    }
    let missing = orbit_studio::tree::missing_labels(&h);
    print!("\n{}", orbit_studio::tree::missing_report(&h, &missing, orbit_core::Platform::Ios));
}
