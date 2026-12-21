//! A job for tests: what it's given in `/in` is walked, each file's lines
//! counted into `/out/counts`, and a copy of each, upper-cased, made under
//! `/out/upper/`. It says what it was asked and what time it thinks it is,
//! and ends as its first argument says.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn walk(dir: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        if entry.file_type()?.is_dir() {
            walk(&entry.path(), found)?;
        } else {
            found.push(entry.path());
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    println!("asked: {}", args.join(" "));
    let since = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(u64::MAX);
    println!("time: {since}");
    let mut found = Vec::new();
    walk(Path::new("/in"), &mut found)?;
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut listed = String::new();
    for path in &found {
        let mut text = String::new();
        fs::File::open(path)?.read_to_string(&mut text)?;
        let rel = path.strip_prefix("/in").unwrap_or(path);
        counts.insert(rel.display().to_string(), text.lines().count());
        let upper = Path::new("/out/upper").join(rel);
        fs::create_dir_all(upper.parent().unwrap_or(Path::new("/out")))?;
        fs::write(&upper, text.to_uppercase())?;
    }
    let mut names: Vec<_> = counts.keys().cloned().collect();
    names.sort();
    for name in names {
        listed.push_str(&format!("{name} {}\n", counts.get(&name).copied().unwrap_or_default()));
    }
    fs::write("/out/counts", listed)?;
    // What it's given can't be changed
    if let Some(first) = found.first() {
        let refused = fs::OpenOptions::new().append(true).open(first).is_err() && fs::write("/in/new", "x").is_err();
        println!("inputs read only: {refused}");
    }
    let mut seek = fs::File::open("/out/counts")?;
    let mut back = String::new();
    seek.read_to_string(&mut back)?;
    eprintln!("wrote {} files, counts {} bytes", found.len(), back.len());
    io::stdout().flush()?;
    match args.first().map(String::as_str) {
        Some("fail") => std::process::exit(3),
        _ => Ok(()),
    }
}
