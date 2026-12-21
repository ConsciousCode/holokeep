//! Rules for what's made through the mount, and what's imported of a
//! watched directory: `.souprules` files, a line to a rule, as a pattern
//! and what's made or imported by that name is.
//!
//! ```text
//! # pattern    settings
//! .obsidian/   detach
//! *.db         pace=30s
//! cache/       app=obsidian inline
//! *.tar        chunker=tar
//! ```
//!
//! A pattern without a slash but at its end matches a name anywhere
//! below the rules' directory; one with a slash, a path from it. A
//! trailing slash matches directories alone. `*` matches any run of a
//! name's bytes, `?` any one.

use std::path::Path;
use std::time::Duration;

/// What a new soup's own rules file, at its top, starts as.
///
/// What applications keep their state in is made anchors of their own,
/// and downloads under way aren't imported by a watched directory till
/// they're done and renamed to what they'll be. No rule is built in: these
/// are only written there, to be changed as anyone likes.
pub const FIRST: &str = "\
# What hk does with what's made in the soup, and in watched folders:
# see the wiki's Rules page. A .souprules lower down says over this one.
.obsidian/ detach
.git/ detach
.vscode/ detach
.idea/ detach
*.part skip
*.crdownload skip
*.download skip
*.partial skip
*.tmp skip
";

/// The name of a directory's rules file.
pub const FILE: &str = ".souprules";

/// The most of a rules file that's read.
pub const MOST: usize = 64 * 1024;

/// What the rules say of something made.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    /// Whether a directory is made an anchor of its own, mounted where
    /// it's made, rather than part of the anchor it's in.
    pub detach: Option<bool>,
    /// The least time between an anchor's commits, for an anchor mounted
    /// by this name.
    pub pace: Option<Duration>,
    /// How many failures it should take to lose a directory made by this
    /// name, which makes it an anchor of its own unless it's `inline`, kept
    /// so.
    pub copies: Option<usize>,
    /// Whether what's by this name in a watched directory is left out of
    /// what's imported of it. So far, the mount makes no use of it.
    pub skip: Option<bool>,
    /// What a file by this name is cut into leaves by, as it's imported:
    /// a program in the soup's `chunkers/` or by its CID, as `hk add -s`
    /// names one, or `size`, every 1 MiB, as it is otherwise.
    pub chunker: Option<std::sync::Arc<str>>,
    /// What says something of a file by this name, as it's imported: the
    /// names of programs in the soup's `extractors/` or their CIDs, with
    /// commas between, or `none`.
    pub extract: Option<std::sync::Arc<str>>,
}

/// What `chunker=` says to cut by size alone, as an outer rule may not.
pub const BY_SIZE: &str = "size";

/// What `extract=` says to run no extractor, as an outer rule may not.
pub const NO_EXTRACTOR: &str = "none";

impl Settings {
    /// These, with what `over` says over them.
    fn and(self, over: Self) -> Self {
        Self { detach: over.detach.or(self.detach), pace: over.pace.or(self.pace), copies: over.copies.or(self.copies), skip: over.skip.or(self.skip), chunker: over.chunker.or(self.chunker), extract: over.extract.or(self.extract) }
    }

    /// Whether what they're said of is left out.
    pub fn skipped(&self) -> bool {
        self.skip == Some(true)
    }

    /// The extractors they name, in order.
    pub fn extractors(&self) -> impl Iterator<Item = &str> {
        self.extract.as_deref().unwrap_or_default().split(',').filter(|name| !name.is_empty() && *name != NO_EXTRACTOR)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Rule {
    pattern: Vec<u8>,
    /// Whether the pattern's a path from the rules' directory, not a name.
    path: bool,
    dir_only: bool,
    /// The application it's for, if not any.
    app: Option<String>,
    settings: Settings,
}

/// A rules file's rules, in order: a later one says over an earlier.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rules(Vec<Rule>);

impl Rules {
    /// The rules of a file's text, and what of it isn't a rule, by line.
    pub fn parse(text: &str) -> (Self, Vec<String>) {
        let mut rules = Vec::new();
        let mut errors = Vec::new();
        for (number, line) in text.lines().enumerate() {
            let line = line.split_once('#').map_or(line, |(rule, _)| rule).trim();
            let mut words = line.split_whitespace();
            let Some(pattern) = words.next() else {
                continue;
            };
            match Rule::parse(pattern, words) {
                Ok(rule) => rules.push(rule),
                Err(e) => errors.push(format!("line {}: {e}", number.saturating_add(1))),
            }
        }
        (Self(rules), errors)
    }

    /// These, then `more`, which say over them.
    #[must_use]
    pub fn then(mut self, more: Self) -> Self {
        self.0.extend(more.0);
        self
    }

    /// What these say of what's made at `rel` from their directory, a
    /// directory if `dir`, by `app` if it's known, over `settings`.
    pub fn apply(&self, settings: Settings, rel: &Path, dir: bool, app: Option<&str>) -> Settings {
        use std::os::unix::ffi::OsStrExt as _;
        let rel = rel.as_os_str().as_bytes();
        let name = rel.rsplit(|&byte| byte == b'/').next().unwrap_or(rel);
        self.0.iter().fold(settings, |settings, rule| {
            let applies = (dir || !rule.dir_only)
                && rule.app.as_deref().is_none_or(|wanted| app == Some(wanted))
                && glob(&rule.pattern, if rule.path { rel } else { name });
            if applies { settings.and(rule.settings.clone()) } else { settings }
        })
    }
}

impl Rule {
    fn parse<'a>(pattern: &str, words: impl Iterator<Item = &'a str>) -> Result<Self, String> {
        let dir_only = pattern.ends_with('/');
        let trimmed = pattern.trim_end_matches('/');
        let path = trimmed.contains('/');
        let trimmed = trimmed.trim_start_matches('/');
        if trimmed.is_empty() {
            return Err(format!("{pattern:?} matches nothing"));
        }
        let mut rule = Self { pattern: trimmed.as_bytes().to_vec(), path, dir_only, app: None, settings: Settings::default() };
        for word in words {
            match word.split_once('=') {
                None if word == "detach" => rule.settings.detach = Some(true),
                None if word == "inline" => rule.settings.detach = Some(false),
                None if word == "skip" => rule.settings.skip = Some(true),
                None if word == "include" => rule.settings.skip = Some(false),
                Some(("pace", pace)) => rule.settings.pace = Some(duration(pace).ok_or_else(|| format!("{pace:?} isn't a time, as 30s, 5m or 1h"))?),
                Some(("app", app)) if !app.is_empty() => rule.app = Some(app.to_owned()),
                Some(("copies", "0")) => return Err("copies=0 isn't yet: a cache dropped under pressure would be left half there".to_owned()),
                Some(("copies", copies)) => rule.settings.copies = Some(copies.parse().ok().filter(|&copies| copies > 0).ok_or_else(|| format!("{copies:?} isn't a number of copies"))?),
                Some(("chunker", name)) if !name.is_empty() && !name.contains('/') => rule.settings.chunker = Some(name.into()),
                Some(("extract", names)) if names.split(',').all(|name| !name.is_empty() && !name.contains('/')) => rule.settings.extract = Some(names.into()),
                _ => return Err(format!("{word:?} isn't a setting: detach, inline, skip, include, pace=<time>, copies=<n>, chunker=<name>, extract=<name>[,<name>...] or app=<name>")),
            }
        }
        Ok(rule)
    }
}

/// A time, as `30s`, `5m`, `1h` or `0`.
fn duration(text: &str) -> Option<Duration> {
    if text == "0" {
        return Some(Duration::ZERO);
    }
    let unit = text.len().checked_sub(1).and_then(|at| text.get(at..))?;
    let n: u64 = text.get(..text.len().saturating_sub(1))?.parse().ok()?;
    match unit {
        "s" => Some(Duration::from_secs(n)),
        "m" => Some(Duration::from_secs(n.checked_mul(60)?)),
        "h" => Some(Duration::from_secs(n.checked_mul(3600)?)),
        _ => None,
    }
}

/// Whether `text` matches `pattern`: `*` for any run of bytes but `/`,
/// `?` for any one.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    match pattern.split_first() {
        None => text.is_empty(),
        Some((b'*', rest)) => {
            let mut at = text;
            loop {
                if glob(rest, at) {
                    return true;
                }
                match at.split_first() {
                    Some((&byte, tail)) if byte != b'/' => at = tail,
                    _ => return false,
                }
            }
        },
        Some((&wanted, rest)) => match text.split_first() {
            Some((&byte, tail)) if byte == wanted || (wanted == b'?' && byte != b'/') => glob(rest, tail),
            _ => false,
        },
    }
}

/// What the app making a request is called: its process's name, as
/// `/proc/<pid>/comm` says.
pub fn app_of(pid: u32) -> Option<String> {
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(comm.trim_end().to_owned()).filter(|comm| !comm.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str, rel: &str, dir: bool, app: Option<&str>) -> Settings {
        let (rules, errors) = Rules::parse(text);
        assert!(errors.is_empty(), "{errors:?}");
        rules.apply(Settings::default(), Path::new(rel), dir, app)
    }

    /// What a new soup's rules say.
    fn said_first(settings: Settings, rel: &Path, dir: bool, app: Option<&str>) -> Settings {
        let (rules, errors) = Rules::parse(FIRST);
        assert!(errors.is_empty(), "{errors:?}");
        rules.apply(settings, rel, dir, app)
    }

    #[test]
    fn rules_say_what_matching_names_are() {
        let detach = Settings { detach: Some(true), ..Settings::default() };
        assert_eq!(said_first(Settings::default(), Path::new("notes/.obsidian"), true, None), detach);
        assert_eq!(said_first(Settings::default(), Path::new(".obsidian"), false, None), Settings::default(), "a directory's rule");
        assert_eq!(said("*.db pace=30s", "app/state.db", false, None).pace, Some(Duration::from_secs(30)));
        assert_eq!(said("*.db pace=30s", "app/state.db-journal", false, None).pace, None);
        assert_eq!(said("cache/ detach # comment", "a/b/cache", true, None), detach, "a name anywhere below");
        assert_eq!(said("a/cache/ detach", "a/cache", true, None), detach, "a path from the rules'");
        assert_eq!(said("a/cache/ detach", "b/a/cache", true, None), Settings::default());
        assert_eq!(said("/top detach", "top", true, None), detach);
        assert_eq!(said("c?che detach", "cache", true, None), detach);
        assert_eq!(said("*/x detach", "a/b/x", true, None), Settings::default(), "* is within a name");
        // Later says over earlier, and only for its app
        let text = ".git/ detach\n.git/ inline app=git\n";
        assert_eq!(said(text, ".git", true, Some("git")).detach, Some(false));
        assert_eq!(said(text, ".git", true, Some("bash")).detach, Some(true));
        assert_eq!(said(text, ".git", true, None).detach, Some(true));
        assert_eq!(said("x pace=1h\nx detach", "x", true, None), Settings { detach: Some(true), pace: Some(Duration::from_hours(1)), ..Settings::default() }, "settings say over only what they say");
        assert_eq!(said("__pycache__/ copies=1", "src/__pycache__", true, None).copies, Some(1));
        // Downloads under way are skipped, unless a later rule says otherwise
        assert!(said_first(Settings::default(), Path::new("film.mkv.part"), false, None).skipped());
        assert!(!said_first(Settings::default(), Path::new("film.mkv"), false, None).skipped());
        assert!(!said("*.part skip\nkeep.part include", "keep.part", false, None).skipped());
        assert!(said("*.part skip\nkeep.part include", "other.part", false, None).skipped());
    }

    #[test]
    fn what_isnt_a_rule_is_said_by_line() {
        let (rules, errors) = Rules::parse("ok detach\n\n  # nothing\nbad sideways\nslow pace=soon\n/ detach\nfine pace=0\ncache copies=0\nmany copies=lots\n");
        assert_eq!(rules.0.len(), 2);
        assert_eq!(errors.len(), 5, "{errors:?}");
        assert!(errors.first().is_some_and(|e| e.starts_with("line 4:")), "{errors:?}");
    }

    #[test]
    fn a_chunker_is_named_and_a_nearer_rule_says_over() {
        let (rules, errors) = Rules::parse("*.tar chunker=tar\nplain.tar chunker=size\n*.zip chunker=\n*.img chunker=a/b\n");
        assert_eq!(errors.len(), 2, "no name, or a path: {errors:?}");
        let chunker = |name: &str| rules.apply(Settings::default(), Path::new(name), false, None).chunker;
        assert_eq!(chunker("x/a.tar").as_deref(), Some("tar"));
        assert_eq!(chunker("plain.tar").as_deref(), Some(BY_SIZE));
        assert_eq!(chunker("a.zip"), None);
        let nearer = Rules::parse("a.tar include\n").0;
        assert_eq!(nearer.apply(rules.apply(Settings::default(), Path::new("a.tar"), false, None), Path::new("a.tar"), false, None).chunker.as_deref(), Some("tar"), "kept where nothing says otherwise");
    }

    #[test]
    fn extractors_are_named_and_a_nearer_rule_says_over() {
        let (rules, errors) = Rules::parse("*.jpg extract=exif
*.mp3 extract=id3,exif
old.jpg extract=none
*.png extract=
*.gif extract=a,,b
");
        assert_eq!(errors.len(), 2, "no name, or an empty one: {errors:?}");
        let extract = |name: &str| rules.apply(Settings::default(), Path::new(name), false, None).extractors().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(extract("a.jpg"), ["exif"]);
        assert_eq!(extract("a.mp3"), ["id3", "exif"]);
        assert!(extract("old.jpg").is_empty());
        assert!(extract("a.png").is_empty());
    }
}
