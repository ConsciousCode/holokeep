//! A job for tests: it asks the model playing its first argument's role
//! each of the rest in turn, as one conversation, through `hk.ask`, and
//! writes each reply, a line of JSON, to `/out/replies`. With a second
//! argument of `nonce=<words>`, it asks with that nonce.

use std::fs;
use std::io;

#[link(wasm_import_module = "hk")]
unsafe extern "C" {
    fn ask(request: *const u8, len: usize, len_at: *mut usize) -> u32;
    fn answer(buf: *mut u8, len: usize) -> u32;
}

/// Words as a JSON string.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A reply's `text`, read back from its JSON.
fn text_of(reply: &str) -> String {
    let start = reply.find("\"text\":\"").map_or(reply.len(), |at| at + 8);
    let mut text = String::new();
    let mut chars = reply[start..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => break,
            '\\' => match chars.next() {
                Some('n') => text.push('\n'),
                Some(c) => text.push(c),
                None => break,
            },
            c => text.push(c),
        }
    }
    text
}

fn asked(request: &str) -> Result<String, u32> {
    let mut len = 0usize;
    let errno = unsafe { ask(request.as_ptr(), request.len(), &mut len) };
    if errno != 0 {
        return Err(errno);
    }
    let mut buf = vec![0u8; len];
    let errno = unsafe { answer(buf.as_mut_ptr(), buf.len()) };
    if errno != 0 {
        return Err(errno);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let role = args.next().unwrap_or_default();
    let mut rest: Vec<String> = args.collect();
    let nonce = match rest.first().and_then(|first| first.strip_prefix("nonce=")) {
        Some(nonce) => {
            let nonce = format!(", \"nonce\": {}", quoted(nonce));
            rest.remove(0);
            nonce
        },
        None => String::new(),
    };
    let mut input: Vec<String> = Vec::new();
    let mut replies = String::new();
    for said in rest {
        input.push(format!("{{\"role\": \"user\", \"content\": {}}}", quoted(&said)));
        let request = format!("{{\"model\": {}, \"instructions\": \"Be brief.\", \"input\": [{}]{nonce}}}", quoted(&role), input.join(", "));
        match asked(&request) {
            Ok(reply) => {
                input.push(format!("{{\"role\": \"assistant\", \"content\": {}}}", quoted(&text_of(&reply))));
                replies.push_str(&reply);
                replies.push('\n');
            },
            Err(errno) => {
                eprintln!("hk.ask said {errno}");
                std::process::exit(2);
            },
        }
    }
    fs::write("/out/replies", replies)
}
