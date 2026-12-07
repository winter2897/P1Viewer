//! `cargo run -p notes --example export -- <folder> <out.csv|out.json>`: same export as the app's Notes panel.
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [dir, out] = &a[..] else { return eprintln!("usage: export <folder> <out.csv|out.json>") };
    let mut files: Vec<_> = std::fs::read_dir(dir).expect("folder").filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_file()).collect();
    files.sort();
    match notes::export(&files, std::path::Path::new(out), None) {
        Ok(n) => println!("{n} notes -> {out}"),
        Err(e) => eprintln!("export failed: {e}"),
    }
}
