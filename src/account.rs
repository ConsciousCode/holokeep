//! What an account may ask of a repo it doesn't own: one of the host's
//! users, of a repo another user owns, through its running node; or a
//! thin client, of its member.
//!
//! It says and sees things as its own account, which the repo signs for
//! with a key of the account's own. Its keeps hold blocks here like
//! anyone's, and what it says stays its own.
//!
//! A command is words separated by tabs, so a tag's name may have
//! spaces; it's answered by lines, an error by a line starting "error: ".

use crate::cid::{BaseCid as _, CidRef as _};
use crate::claim;
use crate::model::Link;
use crate::store::{Catalog, Error};

/// Answer a command for the account the catalog acts for.
pub fn answer(catalog: &mut Catalog, command: &str) -> Vec<String> {
    let words: Vec<&str> = command.split('\t').collect();
    respond(catalog, &words).unwrap_or_else(|e| vec![format!("error: {e}")])
}

/// Answer a command from one of the host's users, on the daemon's socket.
///
/// Besides what any account may ask, blocks, read and written, as a thin
/// client gets and pushes them through its member. Their `hk` reads their
/// files and imports them itself, so the daemon reads nothing of theirs.
///
/// - `get` and CIDs: a line for each, `<cid>\t<base64 data>` for what the
///   account may see here, `missing\t<cid>` for the rest.
/// - `put`, then CIDs each followed by its data in base64: each block that
///   matches its CID is kept for the account, if there's room for them all,
///   within its quota; answered `kept\t<count>`.
pub fn answer_local(catalog: &mut Catalog, command: &str) -> Vec<String> {
    let words: Vec<&str> = command.split('\t').collect();
    let answered = match words.as_slice() {
        ["get", rest @ ..] => get(catalog, rest),
        ["put", rest @ ..] => put(catalog, rest),
        _ => return answer(catalog, command),
    };
    answered.unwrap_or_else(|e| vec![format!("error: {e}")])
}

fn get(catalog: &Catalog, words: &[&str]) -> Result<Vec<String>, String> {
    let failed = |e: Error| e.to_string();
    let mut out = Vec::new();
    for cid in cids(words)? {
        let block = if catalog.visible(cid.multihash()).map_err(failed)? { catalog.get_block(&cid).map_err(failed)? } else { None };
        out.push(block.map_or_else(|| format!("missing\t{cid}"), |block| format!("{cid}\t{}", multibase::Base::Base64.encode(block.data()))));
    }
    Ok(out)
}

fn put(catalog: &Catalog, words: &[&str]) -> Result<Vec<String>, String> {
    let failed = |e: Error| e.to_string();
    let (pairs, rest) = words.as_chunks::<2>();
    if !rest.is_empty() {
        return Err("put takes CIDs each followed by its block's data".into());
    }
    let mut blocks = Vec::with_capacity(pairs.len());
    for [cid, data] in pairs {
        let cid: Link = cid.parse().map_err(|_| format!("not a CID: {cid}"))?;
        let data = multibase::Base::Base64.decode(data).map_err(|_| format!("not base64, the data of {cid}"))?;
        let block = crate::block::Block::verify(cid.clone().into(), data.into_boxed_slice()).map_err(|_| format!("the data isn't {cid}'s"))?;
        blocks.push((cid, block));
    }
    let size = blocks.iter().fold(0u64, |size, (_, block)| size.saturating_add(u64::try_from(block.data().len()).unwrap_or(u64::MAX)));
    if catalog.room().map_err(failed)?.is_some_and(|room| size > room) {
        return Err("there's no room here for that".into());
    }
    if catalog.quota_left().map_err(failed)?.is_some_and(|(_, left)| size > left) {
        return Err("that's past the account's quota here".into());
    }
    for (cid, block) in &blocks {
        catalog.put_block(block, cid.version()).map_err(failed)?;
    }
    Ok(vec![format!("kept\t{}", blocks.len())])
}

fn cids(words: &[&str]) -> Result<Vec<Link>, String> {
    if words.is_empty() {
        return Err("no CIDs".into());
    }
    words.iter().map(|word| word.parse().map_err(|_| format!("not a CID: {word}"))).collect()
}

/// The one tag a command's words are: its name, or, after `--cid`, its CID.
fn one_tag(words: &[&str]) -> Result<Link, String> {
    match words {
        ["--cid", cid] => cid.parse().map_err(|_| format!("not a CID: {cid}")),
        [name] => claim::tag(name).filter(|_| name.len() <= claim::MAX_NAME).ok_or_else(|| format!("a tag's name is 1 to {} bytes", claim::MAX_NAME)),
        _ => Err("name one tag".to_owned()),
    }
}

/// The tags a command's words begin with, by name or, after `--cid`, by
/// CID, and the rest of its words.
fn tags<'a, 'b>(words: &'a [&'b str]) -> Result<(Vec<Link>, &'a [&'b str]), String> {
    match words {
        ["--cid", list, rest @ ..] => Ok((claim::tags(list, true)?, rest)),
        [list, rest @ ..] => Ok((claim::tags(list, false)?, rest)),
        [] => Err("no tag named".to_owned()),
    }
}

fn an_anchor(word: &str) -> Result<Link, String> {
    let anchor: Link = word.parse().map_err(|_| format!("not a CID: {word}"))?;
    if !claim::is_anchor(&anchor) {
        return Err(format!("{anchor} isn't an anchor"));
    }
    Ok(anchor)
}

/// Say when each of these was last modified where it was imported from:
/// each CID, then its time.
fn mtimes(catalog: &mut Catalog, words: &[&str]) -> Result<(), String> {
    let (pairs, []) = words.as_chunks::<2>() else {
        return Err("each CID needs its time".into());
    };
    let mut said = Vec::with_capacity(pairs.len());
    for [cid, mtime] in pairs {
        let cid: Link = cid.parse().map_err(|_| format!("not a CID: {cid}"))?;
        said.push((cid, mtime.parse::<i64>().map_err(|_| format!("not a time in seconds: {mtime}"))?));
    }
    catalog.batch(|catalog| said.iter().try_for_each(|(cid, mtime)| catalog.say_mtime(cid, *mtime))).map_err(|e: Error| e.to_string())
}

fn respond(catalog: &mut Catalog, words: &[&str]) -> Result<Vec<String>, String> {
    let failed = |e: Error| e.to_string();
    let mut out = Vec::new();
    match words {
        ["whoami"] => {
            let account = catalog.account().map_err(failed)?;
            out.push(format!("uid\t{}", catalog.uid()));
            let device = account.as_ref().and_then(|account| account.device.as_ref());
            out.push(format!("device\t{}", device.map_or_else(|| "-".to_owned(), crate::keys::peer_id)));
            let user = account.as_ref().and_then(|account| account.user.as_ref());
            out.push(format!("user\t{}", user.map_or_else(|| "-".to_owned(), crate::keys::peer_id)));
        },
        ["keep", "add", rest @ ..] => {
            let cids = cids(rest)?;
            for cid in &cids {
                let missing = catalog.missing_under(cid).map_err(failed)?;
                if !missing.is_empty() {
                    return Err(format!("{} blocks under {cid} aren't here; a keep needs all of what it keeps", missing.len()));
                }
            }
            catalog.batch(|catalog| {
                for cid in &cids {
                    out.push(catalog.keep(cid)?.to_string());
                }
                Ok::<_, Error>(())
            }).map_err(failed)?;
        },
        ["keep", "rm", rest @ ..] => {
            let cids = cids(rest)?;
            catalog.batch(|catalog| {
                for cid in &cids {
                    out.extend(catalog.unkeep(cid)?.iter().map(ToString::to_string));
                }
                Ok::<_, Error>(())
            }).map_err(failed)?;
        },
        ["keep", "ls"] => out.extend(catalog.claims().ok_or("this repo keeps no claims")?.keeps().map_err(failed)?.iter().map(ToString::to_string)),
        ["tag", "add", rest @ ..] => {
            let (tags, rest) = tags(rest)?;
            let cids = cids(rest)?;
            catalog.batch(|catalog| {
                for (cid, tag) in cids.iter().flat_map(|cid| tags.iter().map(move |tag| (cid, tag))) {
                    out.push(catalog.tag(cid, tag)?.to_string());
                }
                Ok::<_, Error>(())
            }).map_err(failed)?;
        },
        ["tag", "rm", rest @ ..] => {
            let (tags, rest) = tags(rest)?;
            let cids = cids(rest)?;
            catalog.batch(|catalog| {
                for (cid, tag) in cids.iter().flat_map(|cid| tags.iter().map(move |tag| (cid, tag))) {
                    out.extend(catalog.untag(cid, tag)?.iter().map(ToString::to_string));
                }
                Ok::<_, Error>(())
            }).map_err(failed)?;
        },
        ["tag", "ls", cid] => {
            let cid: Link = cid.parse().map_err(|_| format!("not a CID: {cid}"))?;
            let claims = catalog.claims().ok_or("this repo keeps no claims")?;
            for tag in claims.tags(cid.multihash()).map_err(failed)? {
                out.push(claim::tag_name(&tag).map_or_else(|| tag.to_string(), str::to_owned));
            }
        },
        ["tag", "find", rest @ ..] => {
            let claims = catalog.claims().ok_or("this repo keeps no claims")?;
            out.extend(claims.tagged(one_tag(rest)?.multihash()).map_err(failed)?.iter().map(ToString::to_string));
        },
        ["attr", "mtime", rest @ ..] => mtimes(catalog, rest)?,
        ["anchor", "new"] => out.push(catalog.new_anchor().map_err(failed)?.to_string()),
        ["anchor", "root"] => {
            let root = catalog.root_anchor().map_err(failed)?.ok_or("this account has no key yet, so no root anchor")?;
            out.push(root.to_string());
            out.push(catalog.anchor_value(&root).map_err(failed)?.map_or_else(|| "unset".to_owned(), |value| value.to_string()));
        },
        ["anchor", "show", anchor] => {
            let anchor = an_anchor(anchor)?;
            out.push(catalog.anchor_value(&anchor).map_err(failed)?.map_or_else(|| "unset".to_owned(), |value| value.to_string()));
            out.extend(catalog.anchor_history(&anchor).map_err(failed)?.iter().map(|(at, value)| format!("{at}\t{value}")));
        },
        ["anchor", "set", rest @ ..] => {
            let (lazy, rest) = match rest {
                ["--lazy", rest @ ..] => (true, rest),
                rest => (false, rest),
            };
            let [anchor, cid] = rest else {
                return Err("anchor set takes an anchor and a CID".into());
            };
            let (anchor, cid) = (an_anchor(anchor)?, cids(&[cid])?.remove(0));
            let missing = if lazy { Vec::new() } else { catalog.missing_under(&cid).map_err(failed)? };
            if !missing.is_empty() {
                return Err(format!("{} blocks under {cid} aren't here; setting an anchor needs all of it (or set it --lazy)", missing.len()));
            }
            out.push(catalog.batch(|catalog| catalog.set_anchor(&anchor, &cid)).map_err(failed)?.to_string());
        },
        _ => return Err(format!("not something an account can ask: {}", words.join(" "))),
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::Block;
    use crate::cid::{AnyCid, CidVersion, Cidv1Spec};
    use crate::testutil::Scratch;

    /// One of the host's users puts blocks and gets them back through the
    /// daemon, as their account: what they put is theirs to see, not
    /// another account's, and only blocks matching their CIDs are taken,
    /// within the quota.
    #[test]
    fn an_account_puts_and_gets_its_own_blocks() {
        let scratch = Scratch::new("account-blocks");
        let mut repo = Catalog::open_repo(scratch.path()).expect("open");
        let owner = (repo.uid(), repo.signer().expect("signer").clone());
        repo.act_for(owner.0.wrapping_add(1), crate::keys::Key::generate().expect("key")).expect("act");
        let block: Block = Block::hash(Cidv1Spec::default(), b"theirs"[..].into());
        let cid = AnyCid::V1(block.cid().clone()).to_string();
        let data = multibase::Base::Base64.encode(block.data());

        assert_eq!(answer_local(&mut repo, &format!("get\t{cid}")), [format!("missing\t{cid}")]);
        let wrong = multibase::Base::Base64.encode(b"not theirs");
        assert!(answer_local(&mut repo, &format!("put\t{cid}\t{wrong}")).first().is_some_and(|line| line.starts_with("error: ")), "not its CID's");
        assert!(answer_local(&mut repo, &format!("put\t{cid}")).first().is_some_and(|line| line.starts_with("error: ")), "no data");
        assert_eq!(answer_local(&mut repo, &format!("put\t{cid}\t{data}")), ["kept\t1"]);
        assert_eq!(answer_local(&mut repo, &format!("get\t{cid}")), [format!("{cid}\t{data}")]);
        // What any account may ask is asked as before
        assert_eq!(answer_local(&mut repo, &format!("keep\tadd\t{cid}")).len(), 1);

        let big: Block = Block::hash(Cidv1Spec::default(), vec![7u8; 1000].into_boxed_slice());
        repo.set_quota(Some(100));
        let (big_cid, big_data) = (AnyCid::V1(big.cid().clone()).to_string(), multibase::Base::Base64.encode(big.data()));
        assert!(answer_local(&mut repo, &format!("put\t{big_cid}\t{big_data}")).first().is_some_and(|line| line.contains("quota")));
        repo.set_quota(None);

        repo.act_for(owner.0, owner.1).expect("act");
        assert_eq!(answer_local(&mut repo, &format!("get\t{cid}")), [format!("missing\t{cid}")], "another account's");
    }

    #[test]
    fn an_account_says_and_sees_its_own() {
        let scratch = Scratch::new("account");
        let mut repo = Catalog::open_repo(scratch.path()).expect("open");
        let block = Block::hash(Cidv1Spec::default(), b"shared"[..].into());
        repo.put_block(&block, CidVersion::V1).expect("put");
        let cid = AnyCid::V1(block.cid().clone()).to_string();
        let owner = (repo.uid(), repo.signer().expect("signer").clone());
        let other = crate::keys::Key::generate().expect("key");
        repo.act_for(owner.0.wrapping_add(1), other.clone()).expect("act");

        assert_eq!(answer(&mut repo, &format!("tag\tadd\ttwo words\t{cid}")).len(), 1);
        assert_eq!(answer(&mut repo, &format!("tag\tls\t{cid}")), ["two words"]);
        // Several at once, and one that's a block, not the name `--cid`
        assert_eq!(answer(&mut repo, &format!("tag\tadd\tmusic, live,,music\t{cid}")).len(), 2);
        assert_eq!(answer(&mut repo, &format!("tag\tadd\t--cid\t{cid}\t{cid}")).len(), 1);
        assert_eq!(answer(&mut repo, &format!("tag\tfind\t--cid\t{cid}")), std::slice::from_ref(&cid));
        let tags = |repo: &mut Catalog| answer(repo, &format!("tag\tls\t{cid}")).into_iter().collect::<std::collections::BTreeSet<_>>();
        assert_eq!(tags(&mut repo), ["two words".to_owned(), "music".into(), "live".into(), cid.clone()].into());
        assert_eq!(answer(&mut repo, &format!("tag\trm\tmusic,live\t{cid}")).len(), 2);
        assert_eq!(answer(&mut repo, &format!("tag\trm\t--cid\t{cid}\t{cid}")).len(), 1);
        assert_eq!(answer(&mut repo, &format!("tag\tls\t{cid}")), ["two words"]);
        assert!(answer(&mut repo, &format!("tag\tadd\t,\t{cid}")).first().is_some_and(|line| line.starts_with("error: ")));
        assert_eq!(answer(&mut repo, &format!("keep\tadd\t{cid}")).len(), 1);
        assert_eq!(answer(&mut repo, "keep\tls"), std::slice::from_ref(&cid));
        let me = answer(&mut repo, "whoami");
        assert_eq!(me.get(1), Some(&format!("device\t{}", crate::keys::peer_id(&other.id()))));
        assert!(answer(&mut repo, "keep\tadd\tnot a cid").first().is_some_and(|line| line.starts_with("error: ")));
        assert!(answer(&mut repo, "collect").first().is_some_and(|line| line.starts_with("error: ")));

        let anchor = answer(&mut repo, "anchor\tnew").remove(0);
        assert_eq!(answer(&mut repo, &format!("anchor\tset\t{anchor}\t{cid}")).len(), 1);
        let shown = answer(&mut repo, &format!("anchor\tshow\t{anchor}"));
        assert_eq!(shown.first(), Some(&cid));
        assert!(shown.get(1).is_some_and(|line| line.ends_with(&cid)));
        let elsewhere: Block = Block::hash(Cidv1Spec::default(), b"elsewhere"[..].into());
        let missing = AnyCid::V1(elsewhere.cid().clone()).to_string();
        assert!(answer(&mut repo, &format!("anchor\tset\t{anchor}\t{missing}")).first().is_some_and(|line| line.starts_with("error: ")));
        assert_eq!(answer(&mut repo, &format!("anchor\tset\t--lazy\t{anchor}\t{missing}")).len(), 1);
        assert!(answer(&mut repo, &format!("anchor\tset\t{cid}\t{cid}")).first().is_some_and(|line| line.starts_with("error: ")));
        assert_eq!(answer(&mut repo, "anchor\troot").len(), 2);

        repo.act_for(owner.0, owner.1).expect("act");
        assert!(answer(&mut repo, &format!("tag\tls\t{cid}")).is_empty());
        assert!(answer(&mut repo, "keep\tls").is_empty());
    }
}
