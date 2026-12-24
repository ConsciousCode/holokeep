//! Asking a model through another of the user's machines, for a job on one
//! with none for the role it asks: `/holokeep/ask-model/1.0.0`.
//!
//! A job's `hk.ask` that this machine can't answer comes here (see
//! `job::ask::Forward`). The members hosting this node's user are asked in
//! turn, ranked by rendezvous on the question's CID, so the same question
//! goes to the same machine first, wherever it's asked, and two machines
//! rarely answer one question twice. A member answers with the answer's
//! block: one it has kept, or one it asked its own model for now, never
//! asking on again; or why it can't, and the next is asked. Which roles a
//! machine plays is never said ahead: its config may change, and asking is
//! how it's found out.
//!
//! Only members hosting the asker's user are asked or answered, so what's
//! asked goes no further than the user's own machines before a model.

use std::collections::HashMap;

use libp2p::request_response::{self, OutboundRequestId, ResponseChannel};
use libp2p::{PeerId, StreamProtocol};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

use super::{Event, Node, Result};
use crate::cid::CidRef as _;
use crate::job::ask::Request;

pub const PROTOCOL: StreamProtocol = StreamProtocol::new("/holokeep/ask-model/1.0.0");

/// How long a member's answer is waited for: a model may be long about
/// answering, as long as a job's ask waits for it.
pub const ANSWER: std::time::Duration = std::time::Duration::from_mins(11);

/// One ask through members, as this node knows it.
pub type AskId = u64;

/// What a member's asked: a request, as JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Asked {
    request: ByteBuf,
}

/// What it answered: the answer's block, or why there's none.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Answered {
    answer: Option<ByteBuf>,
    why: String,
}

/// An answer to send once this machine's answered what a member asked.
pub type Done = (ResponseChannel<Answered>, Answered);

/// Asks through members, by id; which is being asked of whom; and this
/// machine's answers to members' asks, to send once they're had.
pub struct Asking {
    asks: HashMap<AskId, Ask>,
    sent: HashMap<OutboundRequestId, AskId>,
    next: AskId,
    done: tokio::sync::mpsc::UnboundedSender<Done>,
    pub answers: tokio::sync::mpsc::UnboundedReceiver<Done>,
}

impl Asking {
    pub fn new() -> Self {
        let (done, answers) = tokio::sync::mpsc::unbounded_channel();
        Self { asks: HashMap::new(), sent: HashMap::new(), next: 0, done, answers }
    }
}

/// An ask through members, under way.
struct Ask {
    request: Vec<u8>,
    /// Who's still to be asked, the first next.
    left: Vec<PeerId>,
    /// What each asked said of why it couldn't.
    why: Vec<String>,
}

/// Of members, by their peer IDs, in the order a question asks them: by
/// rendezvous on the question, the same of the same wherever it's asked.
fn ranked(question: &[u8], mut members: Vec<PeerId>) -> Vec<PeerId> {
    use sha2::Digest as _;
    let rank = |peer: &PeerId| sha2::Sha256::new().chain_update(b"holokeep ask\0").chain_update(question).chain_update(b"\0").chain_update(peer.to_bytes()).finalize();
    members.sort_by_cached_key(|peer| std::cmp::Reverse((rank(peer), peer.to_bytes())));
    members
}

impl Node {
    /// Ask a request, as JSON, of the members hosting this node's user, in
    /// turn: it's done when `next` returns `Answered` with the id.
    pub fn ask_model(&mut self, request: Vec<u8>) -> Result<AskId> {
        let id = self.asking.next;
        self.asking.next = id.wrapping_add(1);
        let question = match Request::parse(&request) {
            Ok(parsed) => parsed.question(),
            Err(why) => {
                self.ready.push_back(Event::Answered { id, answer: Err(why) });
                return Ok(id);
            },
        };
        let members = match self.serving_local()? {
            Some(local) => self.swarm.connected_peers().copied().filter(|peer| !self.is_client(peer) && !self.visitors.contains_key(peer) && self.hosts(peer, &local)).collect(),
            None => Vec::new(),
        };
        let mut left = ranked(&question.to_bytes(), members);
        left.reverse();
        self.asking.asks.insert(id, Ask { request, left, why: Vec::new() });
        self.ask_next(id);
        Ok(id)
    }

    /// Ask the next member, or, with none left, finish: none could answer.
    fn ask_next(&mut self, id: AskId) {
        let Some(ask) = self.asking.asks.get_mut(&id) else {
            return;
        };
        let Some(peer) = ask.left.pop() else {
            let why = if ask.why.is_empty() { "no machine of the user's is connected to ask".to_owned() } else { ask.why.join("; ") };
            self.asking.asks.remove(&id);
            self.ready.push_back(Event::Answered { id, answer: Err(why) });
            return;
        };
        let request = self.swarm.behaviour_mut().ask_model.send_request(&peer, Asked { request: ByteBuf::from(ask.request.clone()) });
        self.asking.sent.insert(request, id);
    }

    pub(super) fn on_ask_model(&mut self, event: request_response::Event<Asked, Answered>) -> Result<Option<Event>> {
        match event {
            request_response::Event::Message { peer, message: request_response::Message::Request { request, channel, .. }, .. } => self.asked_model(peer, request, channel)?,
            request_response::Event::Message { peer, message: request_response::Message::Response { request_id, response }, .. } => {
                let Some(id) = self.asking.sent.remove(&request_id) else {
                    return Ok(None);
                };
                if let Some(answer) = response.answer {
                    self.asking.asks.remove(&id);
                    return Ok(Some(Event::Answered { id, answer: Ok(answer.into_vec()) }));
                }
                if let Some(ask) = self.asking.asks.get_mut(&id) {
                    ask.why.push(format!("{peer}: {}", response.why));
                }
                self.ask_next(id);
            },
            request_response::Event::OutboundFailure { peer, request_id, error, .. } => {
                if let Some(id) = self.asking.sent.remove(&request_id) {
                    if let Some(ask) = self.asking.asks.get_mut(&id) {
                        ask.why.push(format!("{peer}: {error}"));
                    }
                    self.ask_next(id);
                }
            },
            _ => {},
        }
        Ok(None)
    }

    /// A member asks this machine a request: answered from the repo, off
    /// the node's thread, if it hosts this node's user (see
    /// `job::ask::answer_for`).
    fn asked_model(&mut self, peer: PeerId, asked: Asked, channel: ResponseChannel<Answered>) -> Result<()> {
        let ours = self.serving_local()?.is_some_and(|local| !self.is_client(&peer) && !self.visitors.contains_key(&peer) && self.hosts(&peer, &local));
        let (true, Some(repo)) = (ours, self.repo.clone()) else {
            let why = if ours { "it has no repo to answer from" } else { "it's not one of the user's machines" };
            let _ = self.swarm.behaviour_mut().ask_model.send_response(channel, Answered { answer: None, why: why.to_owned() });
            return Ok(());
        };
        let (done, node) = (self.asking.done.clone(), crate::keys::from_peer_id(&self.peer_id().to_string()));
        tokio::task::spawn_blocking(move || {
            let answered = match crate::job::ask::answer_for(&repo, &asked.request, node) {
                Ok(answer) => Answered { answer: Some(ByteBuf::from(answer)), why: String::new() },
                Err(why) => Answered { answer: None, why },
            };
            let _ = done.send((channel, answered));
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::ranked;

    #[test]
    fn members_are_asked_in_the_same_order_however_they_re_listed() {
        let members: Vec<libp2p::PeerId> = (0..5).map(|_| libp2p::PeerId::random()).collect();
        let mut backwards = members.clone();
        backwards.reverse();
        assert_eq!(ranked(b"question", members.clone()), ranked(b"question", backwards));
        let firsts: std::collections::HashSet<_> = (0..40u8).filter_map(|n| ranked(&[n], members.clone()).first().copied()).collect();
        assert!(firsts.len() > 1, "each question has a first of its own");
    }
}
