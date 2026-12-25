//! A job tagging a note: given the note as `/in/note`, and asked for the
//! role of the model to ask and then the note's path (`--each` puts it
//! last), it asks for a line saying what the note is and a few tags, and
//! leaves `summary.md` in `/out`: the line, then the tags as Obsidian's
//! `#tags`. Beside it, `answer` holds the answer's CID, to see what model
//! said it, and when; and for a standing job to say of the note, as its
//! attribute and tags, `attrs.toml` holds the line as `summary`, and `tags`
//! the tags, a line each.
//!
//! Only notes, `.md` and `.txt`, are tagged; any other file, or one that
//! isn't text, makes nothing, so it's left out. A note's first 16 KiB are
//! what's asked about, with room for a model that thinks first to answer.
//!
//! Given `/in/guide` too, a note of what to say of the notes of a folder
//! (what their summaries should say, which tags are worth having), it's
//! asked to follow that as well, so one folder's tags can be guided
//! without building the job again.
//!
//! Given `/in/facts`, a folder of what's known of each note by the same
//! path, as `imdb` makes, a note's facts are what's asked about in its
//! place, where there are some: so what's said is still of the note.

use std::fs;
use std::io;

#[link(wasm_import_module = "hk")]
unsafe extern "C" {
    fn ask(request: *const u8, len: usize, len_at: *mut usize) -> u32;
    fn answer(buf: *mut u8, len: usize) -> u32;
}

/// The most of a note asked about.
const MOST: usize = 16 << 10;

/// Where the guide is, if there's one.
const GUIDE: &str = "/in/guide";

/// Where each note's facts are, if anywhere.
const FACTS: &str = "/in/facts";

const INSTRUCTIONS: &str = "You tag notes in a personal archive. Reply with exactly two lines. \
The first: one plain sentence saying what the note is about, not that it's a note. \
The second: `tags:` and then three to six short lowercase tags, separated by commas. \
Nothing else.";

/// Ask a model, through the host: its reply, as JSON, or the errno.
fn asked(request: &serde_json::Value) -> Result<serde_json::Value, u32> {
    let request = request.to_string();
    let mut len = 0usize;
    // SAFETY: hk reads `request` and writes `len`, as `hk.ask` says
    let errno = unsafe { ask(request.as_ptr(), request.len(), &mut len) };
    if errno != 0 {
        return Err(errno);
    }
    let mut reply = vec![0u8; len];
    // SAFETY: hk writes at most `len` bytes into `reply`
    let errno = unsafe { answer(reply.as_mut_ptr(), reply.len()) };
    if errno != 0 {
        return Err(errno);
    }
    serde_json::from_slice(&reply).map_err(|_| 28)
}

/// What a note is and its tags, from what the model said: the first line
/// that isn't the tags, and the tags, each lowercase and one word.
fn read(text: &str) -> (String, Vec<String>) {
    let mut summary = String::new();
    let mut tags = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        match line.strip_prefix("tags:").or_else(|| line.strip_prefix("Tags:")) {
            Some(listed) => {
                for tag in listed.split(',') {
                    let tag: String = tag.trim().trim_start_matches('#').to_lowercase().chars().map(|c| if c.is_whitespace() { '-' } else { c }).filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '/')).collect();
                    if !tag.is_empty() && !tags.contains(&tag) {
                        tags.push(tag);
                    }
                }
            },
            None if summary.is_empty() => summary = line.to_owned(),
            None => {},
        }
    }
    (summary, tags)
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(role), Some(path)) = (args.first(), args.last().filter(|_| args.len() > 1)) else {
        eprintln!("asked: tag <role> <note's path>, as --each gives it");
        std::process::exit(2);
    };
    if !(path.ends_with(".md") || path.ends_with(".txt")) {
        return Ok(());
    }
    let facts = std::path::Path::new(FACTS).join(path);
    let bytes = match fs::read(&facts) {
        Ok(facts) => facts,
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::read("/in/note")?,
        Err(e) => return Err(e),
    };
    let Ok(note) = String::from_utf8(bytes) else {
        return Ok(());
    };
    let mut end = note.len().min(MOST);
    while !note.is_char_boundary(end) {
        end -= 1;
    }
    let instructions = match fs::read_to_string(GUIDE) {
        Ok(guide) => format!("{INSTRUCTIONS}\n\nFor this folder:\n\n{}", guide.trim()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => INSTRUCTIONS.to_owned(),
        Err(e) => return Err(e),
    };
    let request = serde_json::json!({
        "model": role,
        "instructions": instructions,
        "input": format!("The note `{path}`:\n\n{}", &note[..end]),
        "temperature": 0,
        "max_output_tokens": 1000,
    });
    let reply = match asked(&request) {
        Ok(reply) => reply,
        Err(errno) => {
            eprintln!("hk.ask said {errno}");
            std::process::exit(1);
        },
    };
    let (summary, tags) = read(reply["text"].as_str().unwrap_or_default());
    fs::write("/out/attrs.toml", format!("summary = {}\n", serde_json::Value::from(summary.as_str())))?;
    fs::write("/out/tags", tags.iter().map(|tag| format!("{tag}\n")).collect::<String>())?;
    let tags: Vec<String> = tags.iter().map(|tag| format!("#{tag}")).collect();
    fs::write("/out/summary.md", format!("{summary}\n\n{}\n", tags.join(" ")))?;
    fs::write("/out/answer", format!("{}\n", reply["answer"].as_str().unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::read;

    #[test]
    fn what_a_model_says_is_read_as_a_line_and_tags() {
        let (summary, tags) = read("A review of Dune (2021).\ntags: Sci-Fi, #desert planet, sci-fi, review!\n");
        assert_eq!(summary, "A review of Dune (2021).");
        assert_eq!(tags, ["sci-fi", "desert-planet", "review"]);
        assert_eq!(read("Tags: a\n\nOnly this.").0, "Only this.");
    }
}
