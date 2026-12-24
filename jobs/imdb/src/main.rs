//! A job putting what IMDb says of each film beside its note. Given IMDb's
//! datasets as `/in/imdb` (from <https://datasets.imdbws.com>, each
//! `<table>.tsv.gz` or `<table>.tsv`) and a folder of notes as `/in/notes`,
//! each naming its film by a line `imdb: <id>`, it leaves in `/out` a copy
//! of each note, by the same path, with what IMDb says of the film at its
//! top: title, year, runtime, genres, who directed, wrote and starred in it,
//! and its rating.
//!
//! A note naming no film, or one IMDb doesn't have, is copied as it is, so
//! a job run on each note of `/out` (as `tag` is) sees every note. What's
//! read of the datasets is only the rows of the notes' films and the people
//! in them, a table at a time, so the whole of them is never held at once.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// Where the datasets are, the notes, and what's made.
const IMDB: &str = "/in/imdb";
const NOTES: &str = "/in/notes";
const OUT: &str = "/out";

/// The most of each kind of person said of a film.
const DIRECTORS: usize = 3;
const WRITERS: usize = 3;
const CAST: usize = 5;

/// What IMDb says of a film.
#[derive(Default)]
struct Film {
    title: String,
    original: String,
    kind: String,
    year: Option<u32>,
    runtime: Option<u32>,
    genres: Vec<String>,
    rating: Option<(String, u64)>,
    directors: Vec<u32>,
    writers: Vec<u32>,
    /// By their order in the credits: who, and whom they played.
    cast: Vec<(u32, u32, Vec<String>)>,
}

/// An IMDb ID's number (`tt0115491` and `nm0000123` are 115491 and 123),
/// unless it's IMDb's `\N`, nothing.
fn id(field: &str) -> Option<u32> {
    field.trim_start_matches(|c: char| c.is_ascii_alphabetic()).parse().ok()
}

/// What's not IMDb's `\N`, nothing.
fn given(field: &str) -> Option<&str> { (field != "\\N" && !field.is_empty()).then_some(field) }

/// The film a note names by a line `imdb: <id>`: the number, or a `tt` ID,
/// or a link to its page.
fn named(note: &str) -> Option<u32> {
    note.lines().find_map(|line| {
        let said = line.trim().strip_prefix("imdb:")?.trim();
        let said = said.match_indices("tt").find(|(at, _)| said[at + 2..].starts_with(|c: char| c.is_ascii_digit())).map_or(said, |(at, _)| &said[at..]);
        id(said.split(|c: char| !c.is_ascii_alphanumeric()).next()?)
    })
}

/// Each row of a table, after its header, as its fields.
fn rows(dir: &Path, table: &str, mut row: impl FnMut(&[&str])) -> io::Result<()> {
    let gz = dir.join(format!("{table}.tsv.gz"));
    let read: Box<dyn Read> = if gz.exists() {
        Box::new(flate2::read::MultiGzDecoder::new(File::open(gz)?))
    } else {
        Box::new(File::open(dir.join(format!("{table}.tsv")))?)
    };
    let mut lines = BufReader::with_capacity(1 << 20, read);
    let mut line = String::new();
    let mut header = true;
    while { line.clear(); lines.read_line(&mut line)? > 0 } {
        if std::mem::take(&mut header) {
            continue;
        }
        let fields: Vec<&str> = line.trim_end_matches(['\n', '\r']).split('\t').collect();
        row(&fields);
    }
    Ok(())
}

/// What the datasets in `dir` say of each film wanted, and the names of the
/// people in them.
fn films(dir: &Path, wanted: &HashSet<u32>) -> io::Result<(HashMap<u32, Film>, HashMap<u32, String>)> {
    let mut films: HashMap<u32, Film> = HashMap::new();
    let wanted_row = |fields: &[&str]| fields.first().and_then(|field| id(field)).filter(|film| wanted.contains(film));
    rows(dir, "title.basics", |fields| {
        let (Some(film), [_, kind, title, original, _, year, _, runtime, genres, ..]) = (wanted_row(fields), fields) else { return };
        films.insert(film, Film {
            title: (*title).to_owned(),
            original: (*original).to_owned(),
            kind: (*kind).to_owned(),
            year: given(year).and_then(|year| year.parse().ok()),
            runtime: given(runtime).and_then(|runtime| runtime.parse().ok()),
            genres: given(genres).map(|genres| genres.split(',').map(str::to_owned).collect()).unwrap_or_default(),
            ..Film::default()
        });
    })?;
    rows(dir, "title.ratings", |fields| {
        let (Some(film), [_, rating, votes, ..]) = (wanted_row(fields), fields) else { return };
        if let Some(film) = films.get_mut(&film) {
            film.rating = votes.parse().ok().map(|votes| ((*rating).to_owned(), votes));
        }
    })?;
    rows(dir, "title.crew", |fields| {
        let (Some(film), [_, directors, writers, ..]) = (wanted_row(fields), fields) else { return };
        if let Some(film) = films.get_mut(&film) {
            let people = |field: &str| given(field).map(|field| field.split(',').filter_map(id).collect()).unwrap_or_default();
            film.directors = people(directors);
            film.writers = people(writers);
        }
    })?;
    rows(dir, "title.principals", |fields| {
        let (Some(film), [_, order, person, category, _, characters, ..]) = (wanted_row(fields), fields) else { return };
        let (Some(film), Ok(order), Some(person)) = (films.get_mut(&film), order.parse(), id(person)) else { return };
        if matches!(*category, "actor" | "actress" | "self") {
            let played = given(characters).and_then(|characters| serde_json::from_str(characters).ok()).unwrap_or_default();
            film.cast.push((order, person, played));
        }
    })?;
    let mut people: HashSet<u32> = HashSet::new();
    for film in films.values_mut() {
        film.directors.truncate(DIRECTORS);
        film.writers.retain(|writer| !film.directors.contains(writer));
        film.writers.truncate(WRITERS);
        film.cast.sort_by_key(|(order, ..)| *order);
        film.cast.truncate(CAST);
        people.extend(film.directors.iter().chain(&film.writers).chain(film.cast.iter().map(|(_, person, _)| person)));
    }
    let mut names = HashMap::new();
    rows(dir, "name.basics", |fields| {
        let (Some(person), Some(name)) = (fields.first().and_then(|field| id(field)), fields.get(1)) else { return };
        if people.contains(&person) {
            names.insert(person, (*name).to_owned());
        }
    })?;
    Ok((films, names))
}

/// What's said of a film at its note's top, as YAML's front matter, each
/// value written as JSON (which YAML reads), so a title with a colon in it
/// is still one value.
fn facts(number: u32, film: &Film, names: &HashMap<u32, String>) -> String {
    let named = |people: &[u32]| -> Vec<&str> { people.iter().filter_map(|person| names.get(person).map(String::as_str)).collect() };
    let mut said: Vec<(&str, Value)> = vec![("title", json!(film.title))];
    if film.original != film.title {
        said.push(("original title", json!(film.original)));
    }
    said.extend([
        ("year", json!(film.year)),
        ("kind", json!(film.kind)),
        ("runtime", json!(film.runtime.map(|minutes| format!("{minutes} minutes")))),
        ("genres", json!(film.genres)),
        ("directed by", json!(named(&film.directors))),
        ("written by", json!(named(&film.writers))),
    ]);
    let cast: Vec<String> = film.cast.iter().filter_map(|(_, person, played)| {
        let name = names.get(person)?;
        Some(if played.is_empty() { name.clone() } else { format!("{name} ({})", played.join(", ")) })
    }).collect();
    said.push(("starring", json!(cast)));
    if let Some((rating, votes)) = &film.rating {
        said.push(("rating", json!(format!("{rating} of 10, from {votes} votes"))));
    }
    said.push(("imdb", json!(format!("tt{number:07}"))));
    let lines: String = said.iter().filter(|(_, value)| !value.is_null() && value.as_array().is_none_or(|values| !values.is_empty())).map(|(key, value)| format!("{key}: {value}\n")).collect();
    format!("---\n{lines}---\n")
}

/// A note with what's said of its film at its top, in place of the front
/// matter it had, if any (what it said is kept below the facts).
fn with_facts(note: &str, facts: &str) -> String {
    let body = note.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n")).map_or(note, |(_, body)| body).trim_start();
    if body.is_empty() { facts.to_owned() } else { format!("{facts}\n{body}") }
}

/// Each note in a folder, and folders in that, by its path in the folder.
fn notes(dir: &Path, within: &Path, found: &mut BTreeMap<PathBuf, String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = within.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            notes(&entry.path(), &path, found)?;
        } else if path.extension().is_some_and(|extension| extension == "md") {
            if let Ok(note) = String::from_utf8(fs::read(entry.path())?) {
                found.insert(path, note);
            }
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let mut found = BTreeMap::new();
    notes(Path::new(NOTES), Path::new(""), &mut found)?;
    let wanted: HashSet<u32> = found.values().filter_map(|note| named(note)).collect();
    let (films, names) = films(Path::new(IMDB), &wanted)?;
    for (path, note) in &found {
        let made = match named(note) {
            Some(number) => match films.get(&number) {
                Some(film) => with_facts(note, &facts(number, film, &names)),
                None => {
                    eprintln!("{}: IMDb has no tt{number:07}", path.display());
                    note.clone()
                },
            },
            None => note.clone(),
        };
        let to = Path::new(OUT).join(path);
        if let Some(dir) = to.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(to, made)?;
    }
    println!("{} notes, {} of them films IMDb has", found.len(), found.values().filter(|note| named(note).is_some_and(|number| films.contains_key(&number))).count());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Film, facts, named, with_facts};
    use std::collections::HashMap;

    #[test]
    fn a_note_names_its_film_by_number_id_or_link() {
        assert_eq!(named("---\nimdb: 115491\ncreated at: 2025\n---\n"), Some(115_491));
        assert_eq!(named("imdb: tt0115491"), Some(115_491));
        assert_eq!(named("imdb: https://www.imdb.com/title/tt5640450/"), Some(5_640_450));
        assert_eq!(named("Seen it twice."), None);
    }

    #[test]
    fn what_s_said_of_a_film_takes_the_place_of_the_note_s_front_matter() {
        let film = Film { title: "2001: A Space Odyssey".to_owned(), original: "2001: A Space Odyssey".to_owned(), kind: "movie".to_owned(), year: Some(1968), genres: vec!["Sci-Fi".to_owned()], directors: vec![40], cast: vec![(1, 7, vec!["Dave".to_owned()])], ..Film::default() };
        let names = HashMap::from([(40, "Stanley Kubrick".to_owned()), (7, "Keir Dullea".to_owned())]);
        let said = facts(62_622, &film, &names);
        assert_eq!(said, "---\ntitle: \"2001: A Space Odyssey\"\nyear: 1968\nkind: \"movie\"\ngenres: [\"Sci-Fi\"]\ndirected by: [\"Stanley Kubrick\"]\nstarring: [\"Keir Dullea (Dave)\"]\nimdb: \"tt0062622\"\n---\n");
        assert_eq!(with_facts("---\nimdb: 62622\n---\n", &said), said);
        assert_eq!(with_facts("---\nimdb: 62622\n---\nThe best.\n", "F\n"), "F\n\nThe best.\n");
    }
}
