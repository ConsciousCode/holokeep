use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::{Answer, Asker, BY, Request, ask, kept};
use crate::cid::{AnyCid, CidRef as _, CidVersion};
use crate::config;
use crate::job::{By, Job, cid_of, had, run_by};
use crate::model::Link;
use crate::store::Catalog;
use crate::testutil::Scratch;

/// A job asking the model playing its first argument's role each of the
/// rest, as one conversation (`tests/jobs/ask`).
const ASK: &[u8] = include_bytes!("../../../tests/jobs/ask.wasm");

/// The job tagging a note (`jobs/tag`).
const TAG: &[u8] = include_bytes!("../../../jobs/tag.wasm");

/// What a model server's been sent: each request's body, and its
/// `Authorization`, if any.
type Heard = Arc<Mutex<Vec<(serde_json::Value, Option<String>)>>>;

/// A model server speaking chat completions, answering each request "answer
/// <n> to <what was last said>": its base URL, and what it's heard.
fn server() -> (String, Heard) { server_saying(|n, last| Some(format!("answer {n} to {last}"))) }

/// A model server answering each request, the `n`th, what `say` says of
/// it and what was last said in it: no message if nothing, as a model that
/// thought till it ran out of room says.
fn server_saying(say: fn(usize, &str) -> Option<String>) -> (String, Heard) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/v1", listener.local_addr().expect("addr"));
    let heard: Heard = Arc::default();
    let hearing = Arc::clone(&heard);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let (mut len, mut authorization) = (0usize, None);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).expect("read") == 0 || line == "\r\n" {
                    break;
                }
                let (name, value) = line.split_once(':').unwrap_or_default();
                match name.to_ascii_lowercase().as_str() {
                    "content-length" => len = value.trim().parse().expect("length"),
                    "authorization" => authorization = Some(value.trim().to_owned()),
                    _ => {},
                }
            }
            let mut body = vec![0u8; len];
            reader.read_exact(&mut body).expect("body");
            let body: serde_json::Value = serde_json::from_slice(&body).expect("json");
            let last = body["messages"].as_array().and_then(|messages| messages.last()).and_then(|message| message["content"].as_str()).unwrap_or_default().to_owned();
            let n = {
                let mut heard = hearing.lock().expect("lock");
                heard.push((body, authorization));
                heard.len()
            };
            let said = say(n, &last);
            let stopped = if said.is_some() { "stop" } else { "length" };
            let reply = serde_json::json!({
                "model": "fake-1",
                "system_fingerprint": "fp_test",
                "choices": [{"message": {"role": "assistant", "content": said}, "finish_reason": stopped}],
            }).to_string();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
        }
    });
    (url, heard)
}

fn asks(heard: &Heard) -> usize { heard.lock().expect("lock").len() }

fn asker(url: &str) -> Asker {
    Asker { config: Some(config::Ask { url: url.to_owned(), key_file: None, models: BTreeMap::from([("fast".to_owned(), "small-model".to_owned())]) }), node: None, forward: None }
}

fn request(json: &str) -> Request { Request::parse(json.as_bytes()).expect("a request") }

#[test]
fn a_conversation_is_kept_as_messages_each_linking_to_the_one_before() {
    let first = request(r#"{"model": "fast", "instructions": "Be brief.", "input": "Hello"}"#);
    let longer = request(r#"{"model": "fast", "instructions": "Be brief.", "input": [{"role": "user", "content": "Hello"}, {"role": "assistant", "content": [{"type": "output_text", "text": "Hi"}]}, {"role": "user", "content": "Again"}]}"#);
    let (said, asked) = first.blocks();
    let (more, longer_asked) = longer.blocks();
    assert_eq!(said.len(), 2, "the instructions and the input");
    assert_eq!(more.len(), 4);
    let cids = |blocks: &[crate::block::Block]| blocks.iter().map(cid_of).collect::<Vec<_>>();
    assert_eq!(cids(&said), cids(more.get(..2).expect("two")), "what they begin with is the same blocks");
    assert_ne!(cid_of(&asked), cid_of(&longer_asked));
    let nonced = request(r#"{"model": "fast", "instructions": "Be brief.", "input": "Hello", "nonce": "again"}"#);
    assert_eq!(cids(&nonced.blocks().0), cids(&said), "a nonce is of the question, not the conversation");
    assert_ne!(cid_of(&nonced.blocks().1), cid_of(&asked));
    for wrong in [r#"{"input": "Hello"}"#, r#"{"model": "fast"}"#, r#"{"model": "fast", "input": "Hello", "tools": []}"#, r#"{"model": "fast", "input": [{"role": "robot", "content": "Hi"}]}"#] {
        assert!(Request::parse(wrong.as_bytes()).is_err(), "{wrong} is no request");
    }
}

#[test]
fn the_first_answer_is_kept_at_any_temperature_and_a_nonce_asks_again() {
    let scratch = Scratch::new("ask-kept");
    let catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let (url, heard) = server();
    let warm = request(r#"{"model": "fast", "input": "Hello", "temperature": 1.2, "max_output_tokens": 50, "seed": 7}"#);
    let (cid, answer) = ask(&catalog, &asker(&url), &warm).expect("asked");
    assert_eq!(answer.text, "answer 1 to Hello");
    assert_eq!((answer.model.as_str(), answer.fingerprint.as_deref(), answer.finish.as_deref()), ("fake-1", Some("fp_test"), Some("stop")), "what answered is kept with it");
    let sent = heard.lock().expect("lock").first().expect("heard").0.clone();
    assert_eq!(sent["model"], "small-model", "the role's model here is asked");
    assert_eq!((sent["temperature"].as_f64(), sent["max_tokens"].as_u64(), sent["seed"].as_i64()), (Some(1.2), Some(50), Some(7)));
    assert!(sent.get("nonce").is_none());
    assert_eq!(ask(&catalog, &asker(&url), &warm).expect("asked"), (cid.clone(), answer), "asked again, it's what was answered");
    assert_eq!(ask(&catalog, &Asker::default(), &warm).expect("asked").0, cid, "even where no model's asked");
    assert_eq!(asks(&heard), 1);
    assert!(catalog.referenced(cid.multihash()).expect("referenced"), "an answer is kept, as an original is");
    let again = request(r#"{"model": "fast", "input": "Hello", "temperature": 1.2, "max_output_tokens": 50, "seed": 7, "nonce": "once more"}"#);
    let (other, answer) = ask(&catalog, &asker(&url), &again).expect("asked");
    assert_ne!(other, cid);
    assert_eq!(answer.text, "answer 2 to Hello");
    assert_eq!(asks(&heard), 2);
    let err = ask(&catalog, &Asker::default(), &request(r#"{"model": "fast", "input": "Unasked"}"#)).expect_err("no model here");
    assert!(err.contains("no [ask]"), "{err}");
    let err = ask(&catalog, &asker(&url), &request(r#"{"model": "smart", "input": "Hello"}"#)).expect_err("no such role");
    assert!(err.contains("\"smart\""), "{err}");
}

#[test]
fn of_two_answers_to_one_question_the_lowest_cid_is_the_answer() {
    let scratch = Scratch::new("ask-lowest");
    let catalog = Catalog::open_repo(&scratch.path().join("repo")).expect("catalog");
    let question = request(r#"{"model": "fast", "input": "Which?"}"#);
    let (said, block) = question.blocks();
    for block in said.iter().chain([&block]) {
        catalog.put_block(block, CidVersion::V1).expect("put");
    }
    let asked = cid_of(&block);
    let mut answered = Vec::new();
    for text in ["this one", "that one", "the other"] {
        let answer = Answer { asked: asked.clone(), text: text.to_owned(), model: "m".to_owned(), fingerprint: None, finish: None, node: None, at: 1 };
        let block = answer.block();
        catalog.put_block(&block, CidVersion::V1).expect("put");
        catalog.say_made(&cid_of(&block), std::slice::from_ref(&asked), Some(BY)).expect("say");
        answered.push((cid_of(&block), answer));
    }
    answered.sort_by_key(|(cid, _)| cid.to_bytes());
    let lowest = answered.into_iter().next().expect("one");
    assert_eq!(kept(&catalog, &asked).expect("kept"), Some(lowest.clone()));
    assert_eq!(ask(&catalog, &Asker::default(), &question).expect("asked"), lowest, "nothing's asked of what's answered");
}

/// A repo holding `ask`, saying where it asks, if anywhere: the job, of
/// these arguments.
fn asking(repo: &Path, url: Option<&str>, key: Option<PathBuf>, args: &[&str]) -> Job {
    let catalog = Catalog::open_repo(repo).expect("catalog");
    let text = url.map_or_else(String::new, |url| {
        let key = key.map_or_else(String::new, |key| format!("key-file = \"{}\"\n", key.display()));
        format!("[ask]\nurl = \"{url}\"\n{key}models = {{ fast = \"small-model\" }}\n")
    });
    std::fs::write(repo.join(config::FILE), text).expect("config");
    let block = crate::block::Block::hash(crate::cid::Cidv1Spec::new(crate::cid::RAW_CODEC, crate::multihash::MultihashFunc::Sha2_256), ASK.into());
    catalog.put_block(&block, CidVersion::V1).expect("put");
    Job { program: AnyCid::V1(block.cid().clone()), args: args.iter().map(|&arg| arg.to_owned()).collect(), inputs: BTreeMap::new() }
}

fn replies(repo: &Path, out: &Link) -> Vec<String> {
    let catalog = Catalog::open_repo(repo).expect("catalog");
    let file = crate::export::list(&catalog, out).expect("list").into_iter().find(|entry| entry.name == b"replies").expect("replies").cid;
    let text = String::from_utf8(crate::export::read_at(&catalog, &file, 0, 1 << 20).expect("read")).expect("text");
    text.lines().map(|line| serde_json::from_str::<serde_json::Value>(line).expect("json")["text"].as_str().expect("text").to_owned()).collect()
}

#[test]
fn a_job_asks_through_hk_ask_and_what_it_s_answered_is_kept_for_the_next() {
    let scratch = Scratch::new("ask-job");
    let (url, heard) = server();
    let key = scratch.path().join("ask.key");
    std::fs::write(&key, "sk-secret\n").expect("key");
    for (n, by) in [By::Interpreted, By::Compiled(None)].into_iter().enumerate() {
        let repo = scratch.path().join(format!("repo{n}"));
        let before = asks(&heard);
        let job = asking(&repo, Some(&url), Some(key.clone()), &["fast", "Hello", "And then?"]);
        let (ran, had_it) = run_by(&repo, &job, false, by, None).expect("ran");
        assert!(!had_it);
        assert_eq!(ran.ended, crate::job::Ended::Exit(0));
        let first = format!("answer {} to Hello", before.saturating_add(1));
        assert_eq!(replies(&repo, &ran.out), [first.clone(), format!("answer {} to And then?", before.saturating_add(2))]);
        assert_eq!(asks(&heard), before.saturating_add(2));
        let last = heard.lock().expect("lock").last().expect("heard").clone();
        assert_eq!(last.1.as_deref(), Some("Bearer sk-secret"), "the key file's token is sent");
        let said: Vec<&str> = last.0["messages"].as_array().expect("messages").iter().map(|message| message["content"].as_str().expect("content")).collect();
        assert_eq!(said, ["Be brief.", "Hello", first.as_str(), "And then?"], "the whole conversation is sent");
        // Another job beginning the same way has the same first answer
        let longer = asking(&repo, Some(&url), None, &["fast", "Hello", "And then?", "Last?"]);
        let (ran, _) = run_by(&repo, &longer, false, by, None).expect("ran");
        assert_eq!(replies(&repo, &ran.out).first(), Some(&first));
        assert_eq!(asks(&heard), before.saturating_add(3), "only what's new is asked");
        let nonced = asking(&repo, Some(&url), None, &["fast", "nonce=1", "Hello"]);
        let (ran, _) = run_by(&repo, &nonced, false, by, None).expect("ran");
        assert_eq!(replies(&repo, &ran.out), [format!("answer {} to Hello", before.saturating_add(4))], "a nonce asks again");
    }
}

#[test]
fn a_job_that_can_t_ask_makes_nothing_kept_till_it_can() {
    let scratch = Scratch::new("ask-unasked");
    let repo = scratch.path().join("repo");
    let job = asking(&repo, None, None, &["fast", "Hello"]);
    let err = run_by(&repo, &job, false, By::Interpreted, None).expect_err("no model here");
    assert!(err.to_string().contains("no [ask]"), "{err}");
    let catalog = Catalog::open_repo(&repo).expect("catalog");
    assert_eq!(had(&catalog, &job.cid()).expect("had"), None, "what it made then isn't what it makes");
    let (url, heard) = server();
    let job = asking(&repo, Some(&url), None, &["fast", "Hello"]);
    let (ran, _) = run_by(&repo, &job, false, By::Interpreted, None).expect("ran");
    assert_eq!(replies(&repo, &ran.out), ["answer 1 to Hello"]);
    assert_eq!(asks(&heard), 1);
}

#[test]
fn a_role_this_machine_has_no_model_for_is_asked_through_its_node_and_kept_here() {
    let scratch = Scratch::new("ask-forward");
    let (url, heard) = server();
    // The other machine, playing the role
    let there = scratch.path().join("there");
    drop(asking(&there, Some(&url), None, &[]));
    let forwarded = Arc::new(Mutex::new(0usize));
    let counting = Arc::clone(&forwarded);
    let forward: super::Forward = Arc::new(move |json: &[u8]| {
        *counting.lock().expect("lock") += 1;
        super::answer_for(&there, json, None)
    });
    let catalog = Catalog::open_repo(&scratch.path().join("here")).expect("catalog");
    let here = Asker { config: None, node: None, forward: Some(Arc::clone(&forward)) };
    let question = request(r#"{"model": "fast", "instructions": "Be brief.", "input": "Hello", "temperature": 0.5, "nonce": "n"}"#);
    let (cid, answer) = ask(&catalog, &here, &question).expect("asked through the node");
    assert_eq!(answer.text, "answer 1 to Hello");
    assert_eq!(answer.asked, question.question());
    assert!(heard.lock().expect("lock").first().expect("heard").0.get("nonce").is_none(), "a nonce forwarded still isn't sent");
    assert_eq!(kept(&catalog, &question.question()).expect("kept"), Some((cid.clone(), answer)), "it's kept here, as if asked here");
    assert!(catalog.referenced(cid.multihash()).expect("referenced"));
    assert_eq!(ask(&catalog, &here, &question).expect("asked").0, cid);
    assert_eq!((*forwarded.lock().expect("lock"), asks(&heard)), (1, 1), "what's kept isn't asked again, here or there");
    // A machine playing the role asks its own model, not through its node
    let playing = Asker { forward: Some(forward), ..asker(&url) };
    ask(&catalog, &playing, &request(r#"{"model": "fast", "input": "Mine"}"#)).expect("asked");
    assert_eq!((*forwarded.lock().expect("lock"), asks(&heard)), (1, 2));
    // What's forwarded back must answer the question
    let wrong: super::Forward = Arc::new(|_: &[u8]| Ok(b"not an answer".to_vec()));
    let err = ask(&catalog, &Asker { forward: Some(wrong), ..Asker::default() }, &request(r#"{"model": "fast", "input": "Else"}"#)).expect_err("no answer");
    assert!(err.contains("isn't an answer"), "{err}");
    let none: super::Forward = Arc::new(|_: &[u8]| Err("no machine of the user's is connected to ask".to_owned()));
    let err = ask(&catalog, &Asker { forward: Some(none), ..Asker::default() }, &request(r#"{"model": "fast", "input": "Else"}"#)).expect_err("no answer");
    assert!(err.contains("no [ask]") && err.contains("asked through the node, no machine"), "{err}");
}

#[test]
fn a_request_read_back_from_its_json_is_the_same_question() {
    let question = request(r#"{"model": "fast", "instructions": "Be brief.", "input": [{"role": "user", "content": "Hi"}, {"role": "assistant", "content": "Yes?"}, {"role": "user", "content": "More"}], "temperature": 0, "top_p": 0.9, "max_output_tokens": 9, "seed": -3, "nonce": "x"}"#);
    let again = Request::parse(&question.json()).expect("read back");
    assert_eq!(again, question);
    assert_eq!(again.question(), question.question());
}

#[test]
fn a_note_is_tagged_by_the_model_it_asks_and_anything_else_is_left_be() {
    let scratch = Scratch::new("ask-tag");
    let (url, heard) = server_saying(|_, _| Some("A note on Dune (2021), a film seen twice.\ntags: Sci-Fi, #desert planet, film".to_owned()));
    let repo = scratch.path().join("repo");
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    std::fs::write(repo.join(config::FILE), format!("[ask]\nurl = \"{url}\"\nmodels = {{ fast = \"small-model\" }}\n")).expect("config");
    let note = scratch.path().join("Dune.md");
    std::fs::write(&note, "# Dune\nSeen twice. The sandworms!\n").expect("write");
    let importer = crate::import::Importer { hidden: true, ..crate::import::Importer::default() };
    let given = AnyCid::V1(importer.add_path(&note, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
    let program = crate::block::Block::hash(crate::cid::Cidv1Spec::new(crate::cid::RAW_CODEC, crate::multihash::MultihashFunc::Sha2_256), TAG.into());
    catalog.put_block(&program, CidVersion::V1).expect("put");
    let job = |path: &str| Job { program: AnyCid::V1(program.cid().clone()), args: vec!["fast".to_owned(), path.to_owned()], inputs: BTreeMap::from([("note".to_owned(), given.clone())]) };
    drop(catalog);
    let (ran, _) = run_by(&repo, &job("Movies/Dune.md"), false, By::Interpreted, None).expect("ran");
    assert_eq!(ran.ended, crate::job::Ended::Exit(0));
    let catalog = Catalog::open_repo(&repo).expect("catalog");
    let made: BTreeMap<String, String> = crate::export::list(&catalog, &ran.out).expect("list").into_iter().map(|entry| {
        let text = String::from_utf8(crate::export::read_at(&catalog, &entry.cid, 0, 1 << 20).expect("read")).expect("text");
        (String::from_utf8(entry.name).expect("name"), text)
    }).collect();
    assert_eq!(made.get("summary.md").map(String::as_str), Some("A note on Dune (2021), a film seen twice.\n\n#sci-fi #desert-planet #film\n"));
    let answer: Link = made.get("answer").expect("answer").trim().parse().expect("a CID");
    assert!(catalog.referenced(answer.multihash()).expect("referenced"), "the answer named is kept");
    let sent = heard.lock().expect("lock").first().expect("heard").0.clone();
    let said = sent["messages"][1]["content"].as_str().expect("content");
    assert!(said.contains("`Movies/Dune.md`") && said.contains("The sandworms!"), "{said}");
    assert_eq!(sent["temperature"].as_f64(), Some(0.0));
    let (ran, _) = run_by(&repo, &job("Movies/Movies.base"), false, By::Interpreted, None).expect("ran");
    assert!(crate::export::list(&catalog, &ran.out).expect("list").is_empty(), "what isn't a note makes nothing");
    assert_eq!(asks(&heard), 1);
    let guide = scratch.path().join("guide.md");
    std::fs::write(&guide, "Say what the film is about.\n").expect("write");
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    let guide = AnyCid::V1(importer.add_path(&guide, &mut catalog, &mut |_, _| {}).expect("import").expect("root").cid);
    drop(catalog);
    let mut guided = job("Movies/Dune.md");
    guided.inputs.insert("guide".to_owned(), guide);
    let (ran, _) = run_by(&repo, &guided, false, By::Interpreted, None).expect("ran");
    assert_eq!(ran.ended, crate::job::Ended::Exit(0));
    assert_eq!(asks(&heard), 2, "a guided note is asked anew");
    let sent = heard.lock().expect("lock").last().expect("heard").0.clone();
    let instructions = sent["messages"][0]["content"].as_str().expect("instructions");
    assert!(instructions.starts_with("You tag notes") && instructions.ends_with("For this folder:\n\nSay what the film is about."), "{instructions}");
}

#[test]
fn a_note_a_model_gives_no_answer_for_is_left_till_later_and_the_rest_are_put_where_they_go() {
    use crate::job::standing::{Given, Looks, Standing};
    use crate::job::tests::{add, at, pass, stand, text};
    let scratch = Scratch::new("ask-each");
    let (url, heard) = server_saying(|_, last| (!last.contains("THINK")).then(|| "A note.\ntags: one, two".to_owned()));
    let repo = scratch.path().join("repo");
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    std::fs::write(repo.join(config::FILE), format!("[ask]\nurl = \"{url}\"\nmodels = {{ fast = \"small-model\" }}\n")).expect("config");
    let program = crate::block::Block::hash(crate::cid::Cidv1Spec::new(crate::cid::RAW_CODEC, crate::multihash::MultihashFunc::Sha2_256), TAG.into());
    catalog.put_block(&program, CidVersion::V1).expect("put");
    let notes = scratch.path().join("notes");
    std::fs::create_dir_all(&notes).expect("mkdir");
    for (name, said) in [("a.md", "first"), ("b.md", "THINK too long"), ("c.md", "third")] {
        std::fs::write(notes.join(name), said).expect("write");
    }
    let (folder, made) = (catalog.new_anchor().expect("anchor"), catalog.new_anchor().expect("anchor"));
    let given = add(&mut catalog, &notes);
    catalog.set_anchor(&folder, &given).expect("set");
    let standing = Standing { program: Given::Cid(AnyCid::V1(program.cid().clone())), args: vec!["fast".to_owned()], inputs: BTreeMap::new(), each: Some(("note".to_owned(), Given::Cid(folder))), out: Some(made.clone()) };
    stand(&mut catalog, &scratch.path().join("top"), "tag", Some(&standing));
    let mut looks = Looks::default();
    assert_eq!(pass(&repo, &catalog, &mut looks), 2, "a and c, though b between them couldn't be");
    let out = catalog.anchor_value(&made).expect("value").expect("put where it goes");
    let names: Vec<Vec<u8>> = crate::export::list(&catalog, &out).expect("list").into_iter().map(|entry| entry.name).collect();
    assert_eq!(names, [b"a.md".to_vec(), b"c.md".to_vec()]);
    assert_eq!(text(&catalog, &at(&catalog, &out, "c.md/summary.md")), "A note.\n\n#one #two\n");
    assert_eq!(asks(&heard), 3);
    assert_eq!(pass(&repo, &catalog, &mut looks), 0);
    assert_eq!(asks(&heard), 3, "b isn't asked again at the next look, but after a wait");
}

#[test]
fn what_a_note_is_tagged_is_said_of_it_and_marked_unreviewed_till_someone_takes_that_away() {
    use crate::claim::{Value, tag};
    use crate::job::standing::{Given, Looks, Standing};
    use crate::job::tests::{add, at, pass, stand};
    let scratch = Scratch::new("ask-said");
    let (url, _) = server_saying(|n, _| Some(if n <= 2 { "A note.\ntags: sci-fi, desert" } else { "Another.\ntags: desert, space" }.to_owned()));
    let repo = scratch.path().join("repo");
    let mut catalog = Catalog::open_repo(&repo).expect("catalog");
    std::fs::write(repo.join(config::FILE), format!("[ask]\nurl = \"{url}\"\nmodels = {{ fast = \"small-model\" }}\n")).expect("config");
    let program = crate::block::Block::hash(crate::cid::Cidv1Spec::new(crate::cid::RAW_CODEC, crate::multihash::MultihashFunc::Sha2_256), TAG.into());
    catalog.put_block(&program, CidVersion::V1).expect("put");
    let notes = scratch.path().join("notes");
    std::fs::create_dir_all(&notes).expect("mkdir");
    std::fs::write(notes.join("a.md"), "Dune").expect("write");
    std::fs::write(notes.join("b.md"), "Solaris").expect("write");
    let (folder, made) = (catalog.new_anchor().expect("anchor"), catalog.new_anchor().expect("anchor"));
    let given = add(&mut catalog, &notes);
    catalog.set_anchor(&folder, &given).expect("set");
    let (a, b) = (at(&catalog, &given, "a.md"), at(&catalog, &given, "b.md"));
    let t = |name: &str| tag(name).expect("a tag");
    for name in ["favourite", "sci-fi"] {
        catalog.tag(&a, &t(name)).expect("tag");
    }
    let guide = |catalog: &mut Catalog, said: &str| {
        let path = scratch.path().join("guide.md");
        std::fs::write(&path, said).expect("write");
        Given::Cid(add(catalog, &path))
    };
    let standing = |guide: Given| Standing { program: Given::Cid(AnyCid::V1(program.cid().clone())), args: vec!["fast".to_owned()], inputs: BTreeMap::from([("guide".to_owned(), guide)]), each: Some(("note".to_owned(), Given::Cid(folder.clone()))), out: Some(made.clone()) };
    let tags = |catalog: &Catalog, file: &Link| -> Vec<String> {
        catalog.claims().expect("claims").tags(file.multihash()).expect("tags").iter().filter_map(|cid| crate::claim::tag_name(cid).map(str::to_owned)).collect::<std::collections::BTreeSet<_>>().into_iter().collect()
    };
    let attr = |catalog: &Catalog, file: &Link, name: &str| match catalog.attrs_of(file.multihash()).expect("attrs").get(name).and_then(|heads| heads.first()).and_then(|(_, attr)| attr.value().cloned()) {
        Some(Value::Text(text)) => text,
        other => panic!("{name}: {other:?}"),
    };
    let first = guide(&mut catalog, "Be brief.");
    stand(&mut catalog, &scratch.path().join("top"), "tag", Some(&standing(first)));
    let mut looks = Looks::default();
    assert_eq!(pass(&repo, &catalog, &mut looks), 2);
    assert_eq!(attr(&catalog, &a, "hk.tag.summary"), "A note.");
    assert_eq!(tags(&catalog, &a), ["desert", "favourite", "sci-fi", "unreviewed"]);
    assert_eq!(attr(&catalog, &a, "job.tag.tags"), "desert", "sci-fi was theirs before the job's");
    assert_eq!(tags(&catalog, &b), ["desert", "sci-fi", "unreviewed"]);
    catalog.untag(&a, &t("desert")).expect("untag");
    catalog.untag(&b, &t("unreviewed")).expect("untag");
    let second = guide(&mut catalog, "Be briefer.");
    stand(&mut catalog, &scratch.path().join("top"), "tag", Some(&standing(second)));
    assert_eq!(pass(&repo, &catalog, &mut looks), 2);
    assert_eq!(tags(&catalog, &a), ["favourite", "sci-fi", "space", "unreviewed"], "desert, taken away, isn't given back; sci-fi stays theirs");
    assert_eq!(attr(&catalog, &a, "job.tag.tags"), "space");
    assert_eq!(tags(&catalog, &b), ["desert", "sci-fi"], "looked over, it's left as it was");
    assert_eq!(attr(&catalog, &b, "hk.tag.summary"), "Another.", "what it's said to be is still said");
}
