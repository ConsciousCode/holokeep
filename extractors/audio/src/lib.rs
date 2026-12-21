//! What a song or other recording says of itself, in its tags: ID3 in
//! MP3, Vorbis comments in FLAC and Ogg, MP4's in M4A, and the rest the
//! `lofty` crate reads, and how long it is. Each is said as
//! `hk.audio.<name>`: `title`, `artist`, `album`, `albumartist`, `genre`,
//! `date` (as the tag has it), `track` and `disc`, numbers, and `seconds`,
//! how long it plays.
//!
//! `extractors/hk.rs` has how this and hk call each other.

#[path = "../../hk.rs"]
mod hk;

use hk::{File, Said};
use lofty::config::ParseOptions;
use lofty::prelude::*;
use lofty::probe::Probe;

const ABOUT: &str = "interface = 1\ngives = \"attrs\"\n";

/// What it says of the file, if it's audio it reads.
fn said(file: File) -> Option<Said> {
    let tagged = Probe::new(file).options(ParseOptions::new().read_cover_art(false)).guess_file_type().ok()?.read().ok()?;
    let mut said = Said::new("audio");
    if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
        for (name, key) in [
            ("title", ItemKey::TrackTitle),
            ("artist", ItemKey::TrackArtist),
            ("album", ItemKey::AlbumTitle),
            ("albumartist", ItemKey::AlbumArtist),
            ("genre", ItemKey::Genre),
            ("date", ItemKey::RecordingDate),
        ] {
            if let Some(text) = tag.get_string(key) {
                said.text(name, text);
            }
        }
        if let Some(n) = tag.track() {
            said.number("track", n.into());
        }
        if let Some(n) = tag.disk() {
            said.number("disc", n.into());
        }
    }
    let seconds = tagged.properties().duration().as_secs();
    if seconds > 0 {
        said.number("seconds", i64::try_from(seconds).unwrap_or(i64::MAX));
    }
    Some(said)
}
