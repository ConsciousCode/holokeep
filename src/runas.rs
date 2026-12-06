//! Which of this machine's users a mesh user acts as here.
//!
//! A user, by its root key (or its device key, before it's in a mesh), acts
//! on each machine as one of that machine's users, decided there: an
//! account here whose user it is, and whose uid is a real user of the host,
//! or else what `config.toml`'s `[[user]]` entries say, which add to and
//! override the accounts. Anyone else is nobody, as is anyone with
//! accounts under several of the host's users till an entry picks one, so
//! an ambiguity fails closed. Root is never had from an account, only from
//! an entry in a repo root owns, as `/root/.ssh/authorized_keys` grants it.
//!
//! Internal accounts, vaults, friends' vaults and accounts served for
//! someone with a made-up uid, are holokeep's, not the host's, so their
//! users are nobody on it.

use std::collections::HashMap;
use std::path::Path;

use crate::cid::CidRef as _;
use crate::model::Link;
use crate::store::{Account, Catalog};

/// The host's users, from `/etc/passwd`.
#[derive(Debug, Clone, Default)]
pub struct Passwd {
    by_name: HashMap<String, u32>,
    by_uid: HashMap<u32, Login>,
}

/// What a login as one of the host's users takes, from passwd and group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Login {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub home: String,
    pub shell: String,
    /// The groups it's in besides its own, as `/etc/group` says.
    pub groups: Vec<u32>,
}

/// The uid nobody has when passwd doesn't say.
pub const NOBODY: u32 = 65_534;

impl Passwd {
    /// The host's users, as `/etc/passwd` says: none if it can't be read.
    pub fn host() -> Self {
        Self::parse(&std::fs::read_to_string("/etc/passwd").unwrap_or_default())
    }

    /// The users a passwd file's lines say.
    pub fn parse(text: &str) -> Self {
        let mut passwd = Self::default();
        for line in text.lines() {
            let fields: Vec<&str> = line.split(':').collect();
            let (Some(&name), Some(uid), Some(gid)) = (fields.first(), fields.get(2).and_then(|uid| uid.parse::<u32>().ok()), fields.get(3).and_then(|gid| gid.parse::<u32>().ok())) else { continue };
            let field = |i: usize| fields.get(i).copied().unwrap_or_default().to_owned();
            passwd.by_name.entry(name.to_owned()).or_insert(uid);
            passwd.by_uid.entry(uid).or_insert_with(|| Login { name: name.to_owned(), uid, gid, home: field(5), shell: field(6), groups: Vec::new() });
        }
        passwd
    }

    /// The host's users and the groups they're in, as `/etc/passwd` and
    /// `/etc/group` say.
    pub fn with_groups() -> Self {
        let mut passwd = Self::host();
        passwd.grouped(&std::fs::read_to_string("/etc/group").unwrap_or_default());
        passwd
    }

    /// Note the groups a group file's lines put each user in.
    pub fn grouped(&mut self, text: &str) {
        for line in text.lines() {
            let fields: Vec<&str> = line.split(':').collect();
            let (Some(gid), Some(members)) = (fields.get(2).and_then(|gid| gid.parse::<u32>().ok()), fields.get(3)) else { continue };
            for member in members.split(',').filter(|member| !member.is_empty()) {
                let login = self.by_name.get(member).and_then(|uid| self.by_uid.get_mut(uid));
                if let Some(login) = login.filter(|login| login.gid != gid && !login.groups.contains(&gid)) {
                    login.groups.push(gid);
                }
            }
        }
    }

    /// A user's name, if the host has one by that uid.
    pub fn name(&self, uid: u32) -> Option<&str> {
        self.by_uid.get(&uid).map(|login| login.name.as_str())
    }

    /// What a login as the host's user by that uid takes, if it has one.
    pub fn login(&self, uid: u32) -> Option<&Login> {
        self.by_uid.get(&uid)
    }

    /// The uid nobody is here.
    pub fn nobody(&self) -> u32 {
        self.by_name.get("nobody").copied().unwrap_or(NOBODY)
    }

    /// The host's user a `[[user]]` entry's `as` names: a login name, or
    /// a uid the host has.
    fn named(&self, said: &str) -> Option<u32> {
        self.by_name.get(said).copied().or_else(|| said.parse().ok().filter(|uid| self.by_uid.contains_key(uid)))
    }
}

/// Why a user acts as who it does here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// A `[[user]]` entry says so.
    Said,
    /// Its one account here as a user of the host.
    Account,
    /// Nobody: no account here as a user of the host, and no entry.
    Unknown,
    /// Nobody: accounts under several of the host's users, these, and no
    /// entry to pick one.
    Several(Vec<u32>),
    /// Nobody: it would be root, which only an entry in a repo root owns
    /// may say.
    Root,
    /// Nobody: an entry names no user of the host.
    NoSuchUser(String),
}

/// Who a user acts as here: the host's uid, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunsAs {
    pub uid: u32,
    pub why: Why,
}

impl RunsAs {
    /// Whether it's nobody, and so may have no shell.
    pub const fn is_nobody(&self) -> bool {
        !matches!(self.why, Why::Said | Why::Account)
    }
}

/// A `[[user]]` entry: a user's key and the host's user it acts as.
pub trait Said {
    fn key(&self) -> Option<Link>;
    fn runs_as(&self) -> &str;
}

/// An entry of `[[user]]` as it's judged: by the user it names.
struct SaidAs(Option<Link>, String);

impl Said for SaidAs {
    fn key(&self) -> Option<Link> { self.0.clone() }
    fn runs_as(&self) -> &str { &self.1 }
}

/// Who `user` acts as here, of `accounts` and what `said` entries say, in a
/// repo `owner` owns, on a host of `passwd`'s users.
pub fn runs_as(user: &Link, accounts: &[Account], said: &[impl Said], owner: u32, passwd: &Passwd) -> RunsAs {
    let nobody = |why| RunsAs { uid: passwd.nobody(), why };
    let same = |key: &Link| key.multihash() == user.multihash();
    if let Some(entry) = said.iter().find(|entry| entry.key().as_ref().is_some_and(same)) {
        return match passwd.named(entry.runs_as()) {
            Some(0) if owner != 0 => nobody(Why::Root),
            Some(uid) => RunsAs { uid, why: Why::Said },
            None => nobody(Why::NoSuchUser(entry.runs_as().to_owned())),
        };
    }
    let mut host: Vec<u32> = accounts
        .iter()
        .filter(|account| account.user.as_ref().or(account.device.as_ref()).is_some_and(same))
        .map(|account| account.uid)
        .filter(|&uid| !crate::vault::is_vault(uid) && uid < crate::vault::FRIENDS && passwd.name(uid).is_some())
        .collect();
    host.sort_unstable();
    host.dedup();
    match host.as_slice() {
        [] => nobody(Why::Unknown),
        [0] => nobody(Why::Root),
        &[uid] => RunsAs { uid, why: Why::Account },
        several => nobody(Why::Several(several.to_vec())),
    }
}

/// Who `user` acts as on this machine, by the repo in `dir`.
///
/// Of its accounts, its config's `[[user]]` entries and its owner, and the
/// host's passwd. A config that can't be read says nothing; a repo with no
/// claims has no accounts.
pub fn here(dir: &Path, catalog: &Catalog, user: &Link) -> crate::store::Result<RunsAs> {
    use std::os::unix::fs::MetadataExt as _;
    let accounts = catalog.claims().map(crate::store::ClaimStore::accounts).transpose()?.unwrap_or_default();
    // An entry naming a root key names the user its first event names
    let mut said = Vec::new();
    for entry in crate::config::Config::load(dir).map(|config| config.user).unwrap_or_default() {
        let key = entry.key().map(|key| catalog.claims().map(|claims| claims.user_of_root(&key)).transpose().map(|user| user.flatten().unwrap_or(key))).transpose()?;
        said.push(SaidAs(key, entry.runs_as));
    }
    // Not knowing who owns it, it's no one's to say root of
    let owner = std::fs::metadata(dir.join("blocks.db")).map_or(u32::MAX, |meta| meta.uid());
    Ok(runs_as(user, &accounts, &said, owner, &Passwd::host()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\nnobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin\nalice:x:1000:1000::/home/alice:/bin/sh\nbob:x:1001:1001::/home/bob:/bin/sh\n# not a user\n";

    struct Entry(Link, &'static str);

    impl Said for Entry {
        fn key(&self) -> Option<Link> { Some(self.0.clone()) }
        fn runs_as(&self) -> &str { self.1 }
    }

    fn key(seed: u8) -> Link { crate::keys::Key::from_seed(&[seed; 32]).id() }

    fn account(uid: u32, user: Option<&Link>) -> Account {
        Account { uid, device: Some(key(uid.to_le_bytes().first().copied().unwrap_or(0).wrapping_add(100))), user: user.cloned() }
    }

    const NONE: [Entry; 0] = [];

    #[test]
    fn a_user_acts_as_its_one_account_here_and_anyone_else_as_nobody() {
        let (passwd, alice, stranger) = (Passwd::parse(PASSWD), key(1), key(2));
        let accounts = [account(1000, Some(&alice))];
        assert_eq!(runs_as(&alice, &accounts, &NONE, 1000, &passwd), RunsAs { uid: 1000, why: Why::Account });
        assert_eq!(runs_as(&stranger, &accounts, &NONE, 1000, &passwd), RunsAs { uid: 65_534, why: Why::Unknown });
        assert!(runs_as(&stranger, &accounts, &NONE, 1000, &passwd).is_nobody());
        // Before a mesh, an account's user is its device key
        let lone = Account { uid: 1001, device: Some(stranger.clone()), user: None };
        assert_eq!(runs_as(&stranger, &[lone], &NONE, 1000, &passwd).uid, 1001);
    }

    #[test]
    fn an_entry_adds_to_and_overrides_the_accounts() {
        let (passwd, alice) = (Passwd::parse(PASSWD), key(1));
        let accounts = [account(1000, Some(&alice))];
        assert_eq!(runs_as(&alice, &accounts, &[Entry(alice.clone(), "bob")], 1000, &passwd), RunsAs { uid: 1001, why: Why::Said });
        assert_eq!(runs_as(&alice, &[], &[Entry(alice.clone(), "1001")], 1000, &passwd).uid, 1001, "by uid");
        assert_eq!(runs_as(&alice, &accounts, &[Entry(alice.clone(), "carol")], 1000, &passwd).why, Why::NoSuchUser("carol".into()), "and not back to the account");
        assert_eq!(runs_as(&alice, &[], &[Entry(alice.clone(), "4242")], 1000, &passwd).why, Why::NoSuchUser("4242".into()), "a uid the host hasn't");
    }

    #[test]
    fn accounts_under_several_of_the_hosts_users_are_nobody_till_an_entry_picks() {
        let (passwd, alice) = (Passwd::parse(PASSWD), key(1));
        let accounts = [account(1001, Some(&alice)), account(1000, Some(&alice))];
        assert_eq!(runs_as(&alice, &accounts, &NONE, 1000, &passwd).why, Why::Several(vec![1000, 1001]));
        assert_eq!(runs_as(&alice, &accounts, &[Entry(alice.clone(), "alice")], 1000, &passwd).uid, 1000);
    }

    #[test]
    fn root_only_by_an_entry_in_a_repo_root_owns() {
        let (passwd, alice) = (Passwd::parse(PASSWD), key(1));
        assert_eq!(runs_as(&alice, &[account(0, Some(&alice))], &NONE, 0, &passwd).why, Why::Root, "never from an account");
        assert_eq!(runs_as(&alice, &[], &[Entry(alice.clone(), "root")], 1000, &passwd).why, Why::Root, "nor another's config");
        assert_eq!(runs_as(&alice, &[], &[Entry(alice.clone(), "0")], 1000, &passwd).why, Why::Root);
        assert_eq!(runs_as(&alice, &[], &[Entry(alice.clone(), "root")], 0, &passwd), RunsAs { uid: 0, why: Why::Said });
    }

    #[test]
    fn internal_accounts_are_no_user_of_the_host() {
        let (passwd, alice) = (Passwd::parse(PASSWD), key(1));
        let passwd_with_them = Passwd::parse(&format!("{PASSWD}vault:x:{}:1::/:/bin/sh\nfriend:x:{}:1::/:/bin/sh\n", crate::vault::vault_of(1000), crate::vault::FRIENDS));
        for uid in [crate::vault::vault_of(1000), crate::vault::FRIENDS, 4_000_000_001] {
            assert_eq!(runs_as(&alice, &[account(uid, Some(&alice))], &NONE, 1000, &passwd).why, Why::Unknown, "{uid}");
            assert_eq!(runs_as(&alice, &[account(uid, Some(&alice))], &NONE, 1000, &passwd_with_them).why, Why::Unknown, "{uid}, even named");
        }
    }

    #[test]
    fn nobody_is_whoever_passwd_says_or_65534() {
        assert_eq!(Passwd::parse("nobody:x:99:99::/:/sbin/nologin\n").nobody(), 99);
        assert_eq!(Passwd::parse("").nobody(), NOBODY);
        assert_eq!(Passwd::parse(PASSWD).name(1001), Some("bob"));
    }

    #[test]
    fn a_login_is_had_of_passwd_and_group() {
        let mut passwd = Passwd::parse(PASSWD);
        passwd.grouped("sudo:x:27:alice\nalice:x:1000:alice\nshared:x:500:bob,alice,nobody-here\n");
        let alice = passwd.login(1000).cloned();
        assert_eq!(alice, Some(Login { name: "alice".into(), uid: 1000, gid: 1000, home: "/home/alice".into(), shell: "/bin/sh".into(), groups: vec![27, 500] }), "its own group not twice");
        assert_eq!(passwd.login(1001).map(|bob| bob.groups.clone()), Some(vec![500]));
        assert_eq!(passwd.login(4242), None);
    }
}
