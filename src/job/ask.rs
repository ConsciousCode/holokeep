//! Asking a model: `hk.ask`, which a job's program imports to ask the
//! machine it's run on, which holds the keys and the network.
//!
//! What's asked is the stateless part of an Open Responses request, as
//! JSON: `model`, the role wanted ("fast", "smart"), not a model's own
//! name; `instructions`; `input`, words or a list of messages, each a
//! `role` and its `content`; and `temperature`, `top_p`,
//! `max_output_tokens` and `seed`. Beside them, `nonce`: words of the
//! job's own, never sent, so a question can be asked again.
//!
//! It's kept as blocks, each message linking to the one before, so a
//! conversation up to a message is that message's CID, and what two
//! conversations begin with is kept once. The request links to its last
//! message: its CID is the question, all of it.
//!
//! The first answer to a question is kept, at any temperature, and is the
//! answer from then on: a model's answer can't be worked out again, so it's
//! an original, kept like a file that's added (see `Catalog::keep`), and
//! said to be the answer by this user (a `derive`, by `ask`). Should two
//! machines answer the same question, the answer with the lowest CID is the
//! one, and the other is left as what was said. With the answer is kept what
//! answered: the model the reply names, its fingerprint if any, the machine,
//! the time; none of it is the question.
//!
//! Each machine's `[ask]` in its config says where it asks and what model
//! plays each role there (see `config::Ask`). A machine with no model for
//! the role asks through its node instead (`Forward`): the user's other
//! machines are asked in turn till one answers (see
//! `net::node::ask_model`), and the answer is kept here as if asked here.

use std::collections::BTreeMap;
use std::path::Path;

use super::{block_of, cid_of};
use crate::block::Block;
use crate::cid::{CidRef as _, CidVersion};
use crate::dagcbor;
use crate::dagjson;
use crate::export;
use crate::model::{Ipld, Link};
use crate::store::{Catalog, Result};

/// The module a program imports `ask` and `answer` from.
pub const MODULE: &str = "hk";

/// What says an answer's the answer to a question.
pub const BY: &str = "ask";

/// The longest answer block read back.
const ANSWER_MOST: usize = 4 << 20;

/// One message of a conversation: who said it, and what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// `system`, `developer`, `user` or `assistant`.
    pub role: String,
    pub content: String,
}

/// A question for a model.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// The role wanted, which each machine's config says a model plays.
    pub model: String,
    /// The conversation, the instructions first, as a system message.
    pub messages: Vec<Message>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub max_output_tokens: Option<u64>,
    pub seed: Option<i64>,
    /// The job's own words, never sent: another asks again.
    pub nonce: Option<String>,
}

/// What's asked of a request that isn't there, or is but isn't so.
fn wrong(what: &str) -> String { format!("what's asked {what}") }

fn number(value: Option<&Ipld>, name: &str) -> std::result::Result<Option<f64>, String> {
    match value {
        None | Some(Ipld::Null) => Ok(None),
        Some(Ipld::Float(float)) => Ok(Some(*float)),
        Some(Ipld::Integer(int)) => i32::try_from(*int).map(|int| Some(f64::from(int))).map_err(|_| wrong(&format!("has a `{name}` too big"))),
        Some(_) => Err(wrong(&format!("has a `{name}` that's no number"))),
    }
}

fn integer<T: TryFrom<i128>>(value: Option<&Ipld>, name: &str) -> std::result::Result<Option<T>, String> {
    match value {
        None | Some(Ipld::Null) => Ok(None),
        Some(Ipld::Integer(int)) => T::try_from(*int).map(Some).map_err(|_| wrong(&format!("has a `{name}` out of range"))),
        Some(_) => Err(wrong(&format!("has a `{name}` that's no whole number"))),
    }
}

impl Message {
    /// A message of `input`: a `role` and its `content`, words or a list of
    /// parts, each of `text`.
    fn of(item: Ipld) -> std::result::Result<Self, String> {
        let Ipld::Map(mut map) = item else {
            return Err(wrong("has an `input` message that's no map"));
        };
        if map.get("type").is_some_and(|kind| *kind != Ipld::String("message".into())) {
            return Err(wrong("has an `input` item that's no message: only messages are asked here"));
        }
        let role = match map.remove("role") {
            Some(Ipld::String(role)) if matches!(role.as_str(), "system" | "developer" | "user" | "assistant") => role,
            _ => return Err(wrong("has a message whose `role` isn't system, developer, user or assistant")),
        };
        let content = match map.remove("content") {
            Some(Ipld::String(text)) => text,
            Some(Ipld::List(parts)) => parts.into_iter().map(|part| match part {
                Ipld::Map(mut part) => match part.remove("text") {
                    Some(Ipld::String(text)) => Ok(text),
                    _ => Err(wrong("has a part of a message that isn't words: only `text` is asked here")),
                },
                _ => Err(wrong("has a part of a message that's no map")),
            }).collect::<std::result::Result<String, String>>()?,
            _ => return Err(wrong("has a message with no `content`")),
        };
        Ok(Self { role, content })
    }

    fn ipld(&self, before: Option<&Link>) -> Ipld {
        let mut map = BTreeMap::from([("role".to_owned(), Ipld::String(self.role.clone())), ("content".to_owned(), Ipld::String(self.content.clone()))]);
        if let Some(before) = before {
            map.insert("prev".to_owned(), Ipld::Link(before.clone()));
        }
        Ipld::Map(map)
    }
}

impl Request {
    /// A request, from what a program hands `hk.ask`: why not, if it's not
    /// one.
    pub fn parse(json: &[u8]) -> std::result::Result<Self, String> {
        let Ipld::Map(mut map) = dagjson::from_slice::<Ipld>(json).map_err(|e| format!("what's asked isn't JSON: {e}"))? else {
            return Err(wrong("isn't a map, as a request is"));
        };
        let Some(Ipld::String(model)) = map.remove("model") else {
            return Err(wrong("names no `model`, the role wanted"));
        };
        let mut messages = Vec::new();
        match map.remove("instructions") {
            None | Some(Ipld::Null) => {},
            Some(Ipld::String(text)) => messages.push(Message { role: "system".into(), content: text }),
            Some(_) => return Err(wrong("has `instructions` that aren't words")),
        }
        match map.remove("input") {
            Some(Ipld::String(text)) => messages.push(Message { role: "user".into(), content: text }),
            Some(Ipld::List(items)) if !items.is_empty() => {
                for item in items {
                    messages.push(Message::of(item)?);
                }
            },
            _ => return Err(wrong("has no `input`: words, or a list of messages")),
        }
        let request = Self {
            model,
            messages,
            temperature: number(map.remove("temperature").as_ref(), "temperature")?,
            top_p: number(map.remove("top_p").as_ref(), "top_p")?,
            max_output_tokens: integer(map.remove("max_output_tokens").as_ref(), "max_output_tokens")?,
            seed: integer(map.remove("seed").as_ref(), "seed")?,
            nonce: match map.remove("nonce") {
                None | Some(Ipld::Null) => None,
                Some(Ipld::String(nonce)) => Some(nonce),
                Some(_) => return Err(wrong("has a `nonce` that isn't words")),
            },
        };
        if let Some(name) = map.keys().next() {
            return Err(wrong(&format!("has `{name}`, which isn't asked here: only model, instructions, input, temperature, top_p, max_output_tokens, seed and nonce are")));
        }
        Ok(request)
    }

    /// It as JSON a request is read from, the same request again.
    pub fn json(&self) -> Vec<u8> {
        let input = self.messages.iter().map(|message| Ipld::Map(BTreeMap::from([("role".to_owned(), Ipld::String(message.role.clone())), ("content".to_owned(), Ipld::String(message.content.clone()))]))).collect();
        let mut map = BTreeMap::from([("model".to_owned(), Ipld::String(self.model.clone())), ("input".to_owned(), Ipld::List(input))]);
        let said = [
            ("temperature", self.temperature.map(Ipld::Float)),
            ("top_p", self.top_p.map(Ipld::Float)),
            ("max_output_tokens", self.max_output_tokens.map(|most| Ipld::Integer(most.into()))),
            ("seed", self.seed.map(|seed| Ipld::Integer(seed.into()))),
            ("nonce", self.nonce.clone().map(Ipld::String)),
        ];
        map.extend(said.into_iter().filter_map(|(name, value)| Some((name.to_owned(), value?))));
        dagjson::to_vec(&Ipld::Map(map)).unwrap_or_default()
    }

    /// The question it is: its block's CID.
    pub fn question(&self) -> Link { cid_of(&self.blocks().1) }

    /// Its blocks: each message, linking to the one before, and the
    /// request, linking to the last.
    pub fn blocks(&self) -> (Vec<Block>, Block) {
        let mut messages: Vec<Block> = Vec::new();
        for message in &self.messages {
            let before = messages.last().map(cid_of);
            messages.push(block_of(&message.ipld(before.as_ref())));
        }
        let mut map = BTreeMap::from([("model".to_owned(), Ipld::String(self.model.clone()))]);
        if let Some(last) = messages.last() {
            map.insert("last".to_owned(), Ipld::Link(cid_of(last)));
        }
        let mut put = |name: &str, value: Option<Ipld>| {
            if let Some(value) = value {
                map.insert(name.to_owned(), value);
            }
        };
        put("temperature", self.temperature.map(Ipld::Float));
        put("top_p", self.top_p.map(Ipld::Float));
        put("max_output_tokens", self.max_output_tokens.map(|most| Ipld::Integer(most.into())));
        put("seed", self.seed.map(|seed| Ipld::Integer(seed.into())));
        put("nonce", self.nonce.clone().map(Ipld::String));
        (messages, block_of(&Ipld::Map(map)))
    }
}

/// A model's answer to a question, and what answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The question, a request's CID.
    pub asked: Link,
    pub text: String,
    /// The model the reply names, or else the one asked for it.
    pub model: String,
    /// What the reply says of the system that answered, if anything.
    pub fingerprint: Option<String>,
    /// Why it stopped, as the reply says: `stop`, `length`.
    pub finish: Option<String>,
    /// The machine that asked, by its key.
    pub node: Option<Link>,
    /// When, in seconds since the epoch.
    pub at: u64,
}

impl Answer {
    fn ipld(&self) -> Ipld {
        let mut map = BTreeMap::from([
            ("asked".to_owned(), Ipld::Link(self.asked.clone())),
            ("text".to_owned(), Ipld::String(self.text.clone())),
            ("model".to_owned(), Ipld::String(self.model.clone())),
            ("at".to_owned(), Ipld::Integer(self.at.into())),
        ]);
        let said = [("fingerprint", self.fingerprint.clone().map(Ipld::String)), ("finish", self.finish.clone().map(Ipld::String)), ("node", self.node.clone().map(Ipld::Link))];
        map.extend(said.into_iter().filter_map(|(name, value)| Some((name.to_owned(), value?))));
        Ipld::Map(map)
    }

    fn from_ipld(ipld: &Ipld) -> Option<Self> {
        let Ipld::Map(map) = ipld else {
            return None;
        };
        let words = |name: &str| match map.get(name) {
            Some(Ipld::String(text)) => Some(text.clone()),
            _ => None,
        };
        let Some(Ipld::Link(asked)) = map.get("asked") else {
            return None;
        };
        let Some(Ipld::Integer(at)) = map.get("at") else {
            return None;
        };
        let node = match map.get("node") {
            Some(Ipld::Link(node)) => Some(node.clone()),
            _ => None,
        };
        Some(Self { asked: asked.clone(), text: words("text")?, model: words("model")?, fingerprint: words("fingerprint"), finish: words("finish"), node, at: u64::try_from(*at).ok()? })
    }

    pub fn block(&self) -> Block { block_of(&self.ipld()) }
}

/// The answer to a question, if it's been answered: of those this user's
/// said are, the one with the lowest CID, so every machine has the same.
pub fn kept(catalog: &Catalog, asked: &Link) -> Result<Option<(Link, Answer)>> {
    let mut lowest: Option<(Link, Answer)> = None;
    for made in catalog.made_into(asked.multihash())? {
        if made.by() != Some(BY) || made.from() != std::slice::from_ref(asked) {
            continue;
        }
        for target in made.target() {
            if lowest.as_ref().is_some_and(|(cid, _)| cid.to_bytes() <= target.to_bytes()) {
                continue;
            }
            let Ok(bytes) = export::read_at(catalog, target, 0, ANSWER_MOST) else {
                continue;
            };
            if let Some(answer) = dagcbor::from_slice::<Ipld>(&bytes).ok().as_ref().and_then(Answer::from_ipld).filter(|answer| answer.asked == *asked) {
                lowest = Some((target.clone(), answer));
            }
        }
    }
    Ok(lowest)
}

/// What asks another machine, through this one's node: a request, as JSON,
/// and the answer's block, or why there's none.
pub type Forward = std::sync::Arc<dyn Fn(&[u8]) -> std::result::Result<Vec<u8>, String> + Send + Sync>;

/// What a machine asks with: where, from its config; its key, to say it
/// asked; and, for a role it has no model for, its node, to ask another.
#[derive(Clone, Default)]
pub struct Asker {
    pub config: Option<crate::config::Ask>,
    pub node: Option<Link>,
    pub forward: Option<Forward>,
}

impl std::fmt::Debug for Asker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Asker").field("config", &self.config).field("node", &self.node).field("forward", &self.forward.is_some()).finish()
    }
}

/// The answer to a question: the one kept, or else the model's, asked now
/// and kept. Why not, if it can't be asked here.
pub fn ask(catalog: &Catalog, asker: &Asker, request: &Request) -> std::result::Result<(Link, Answer), String> {
    let (messages, block) = request.blocks();
    for block in messages.iter().chain([&block]) {
        catalog.put_block(block, CidVersion::V1).map_err(|e| e.to_string())?;
    }
    let question = cid_of(&block);
    if let Some(kept) = kept(catalog, &question).map_err(|e| e.to_string())? {
        return Ok(kept);
    }
    let here = asker.config.as_ref().ok_or_else(|| "this machine asks no model: its config has no [ask]".to_owned()).and_then(|config| {
        config.models.get(&request.model).map(|model| (config, model)).ok_or_else(|| format!("no model plays {:?} on this machine: its config's [ask] models don't say", request.model))
    });
    let (config, model) = match (here, &asker.forward) {
        (Ok(here), _) => here,
        (Err(why), None) => return Err(why),
        (Err(why), Some(forward)) => {
            let answered = forward(&request.json()).map_err(|elsewhere| format!("{why}; asked through the node, {elsewhere}"))?;
            return forwarded(catalog, &question, answered);
        },
    };
    let reply = chat(config, model, request)?;
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    let answer = Answer { asked: question.clone(), text: reply.text, model: reply.model.unwrap_or_else(|| model.clone()), fingerprint: reply.fingerprint, finish: reply.finish, node: asker.node.clone(), at };
    said(catalog, &question, &answer.block(), answer)
}

/// Keep an answer to a question, saying it's the answer: what's then the
/// answer, the lowest, as another machine's may have come meanwhile.
fn said(catalog: &Catalog, question: &Link, block: &Block, answer: Answer) -> std::result::Result<(Link, Answer), String> {
    let cid = cid_of(block);
    catalog.put_block(block, CidVersion::V1).map_err(|e| e.to_string())?;
    catalog.say_made(&cid, std::slice::from_ref(question), Some(BY)).map_err(|e| e.to_string())?;
    catalog.keep(&cid).map_err(|e| e.to_string())?;
    Ok(kept(catalog, question).map_err(|e| e.to_string())?.unwrap_or((cid, answer)))
}

/// An answer another machine gave, its block's bytes: kept as if asked
/// here, if it's an answer to the question.
fn forwarded(catalog: &Catalog, question: &Link, bytes: Vec<u8>) -> std::result::Result<(Link, Answer), String> {
    let block = Block::hash(crate::cid::Cidv1Spec::new(crate::cid::DAG_CBOR_CODEC, crate::multihash::MultihashFunc::Sha2_256), bytes.into());
    let answer = dagcbor::from_slice::<Ipld>(block.data()).ok().as_ref().and_then(Answer::from_ipld).filter(|answer| answer.asked == *question).ok_or("what another machine answered isn't an answer to the question")?;
    said(catalog, question, &block, answer)
}

/// Answer a request, as JSON, that another of the user's machines forwards:
/// the answer's block, or why not.
///
/// It's answered from the repo in `repo`, as the machine of key `node`: the
/// answer kept, or this machine's model asked now, never forwarded again.
pub fn answer_for(repo: &Path, json: &[u8], node: Option<Link>) -> std::result::Result<Vec<u8>, String> {
    let request = Request::parse(json)?;
    let catalog = Catalog::open_repo(repo).map_err(|e| e.to_string())?;
    let config = crate::config::Config::load(repo).map_err(|e| e.to_string())?.ask;
    let (_, answer) = ask(&catalog, &Asker { config, node, forward: None }, &request)?;
    Ok(answer.block().data().to_vec())
}

/// What a program's handed back of an answer, as JSON: its `text`, the
/// `model` that answered, and the `answer`'s CID.
pub fn reply(cid: &Link, answer: &Answer) -> Vec<u8> {
    let map = BTreeMap::from([
        ("text".to_owned(), Ipld::String(answer.text.clone())),
        ("model".to_owned(), Ipld::String(answer.model.clone())),
        ("answer".to_owned(), Ipld::String(cid.to_string())),
    ]);
    dagjson::to_vec(&Ipld::Map(map)).unwrap_or_default()
}

/// What a model's reply says.
struct Reply {
    text: String,
    model: Option<String>,
    fingerprint: Option<String>,
    finish: Option<String>,
}

/// Every ask's agent, so a server's connection is kept for the next. A
/// model may be long about answering.
#[cfg(feature = "net")]
fn agent() -> &'static ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .user_agent(concat!("holokeep/", env!("CARGO_PKG_VERSION")))
            .timeout_global(Some(std::time::Duration::from_mins(10)))
            .http_status_as_error(false)
            .build()
            .into()
    })
}

/// Ask a model, by its name here, over `OpenAI`'s chat completions.
#[cfg(feature = "net")]
fn chat(config: &crate::config::Ask, model: &str, request: &Request) -> std::result::Result<Reply, String> {
    use serde_json::{Value, json};
    let mut body = json!({
        "model": model,
        "messages": request.messages.iter().map(|message| json!({"role": message.role, "content": message.content})).collect::<Vec<_>>(),
    });
    if let Value::Object(body) = &mut body {
        let said = [("temperature", request.temperature.map(Value::from)), ("top_p", request.top_p.map(Value::from)), ("max_tokens", request.max_output_tokens.map(Value::from)), ("seed", request.seed.map(Value::from))];
        body.extend(said.into_iter().filter_map(|(name, value)| Some((name.to_owned(), value?))));
    }
    let url = format!("{}/chat/completions", config.url.trim_end_matches('/'));
    let mut call = agent().post(&url).header("Content-Type", "application/json");
    if let Some(key) = config.key().map_err(|e| e.to_string())? {
        call = call.header("Authorization", format!("Bearer {key}"));
    }
    let mut response = call.send(body.to_string().as_bytes()).map_err(|e| format!("{url}: {e}"))?;
    let status = response.status();
    let text = response.body_mut().read_to_string().map_err(|e| format!("{url}: {e}"))?;
    if !status.is_success() {
        return Err(format!("{url} said {status}: {}", text.chars().take(500).collect::<String>()));
    }
    let value: Value = serde_json::from_str(&text).map_err(|e| format!("{url} said what isn't JSON: {e}"))?;
    let choice = value.get("choices").and_then(|choices| choices.get(0));
    let words = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
    Ok(Reply {
        text: words(choice.and_then(|choice| choice.pointer("/message/content"))).ok_or_else(|| {
            let stopped = words(choice.and_then(|choice| choice.get("finish_reason"))).map_or_else(String::new, |why| format!(", having stopped: {why}"));
            format!("{url} said no message{stopped}")
        })?,
        model: words(value.get("model")),
        fingerprint: words(value.get("system_fingerprint")),
        finish: words(choice.and_then(|choice| choice.get("finish_reason"))),
    })
}

#[cfg(not(feature = "net"))]
fn chat(_: &crate::config::Ask, _: &str, _: &Request) -> std::result::Result<Reply, String> {
    Err("this hk is built without the network, so asks no model".into())
}

// Most ask a model server of their own, over the network
#[cfg(test)]
#[cfg(feature = "net")]
mod tests;
