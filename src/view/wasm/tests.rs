use std::cell::Cell;
use std::io::Write as _;

use super::*;

/// The view of bzip2 that's built in `views/`.
pub const BZ2: &[u8] = include_bytes!("../../../views/bz2.wasm");

pub fn bzip2(data: &[u8]) -> Vec<u8> {
    let mut out = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
    out.write_all(data).expect("pack");
    out.finish().expect("pack")
}

/// Bytes, one read of which may fail, as a block that isn't here does.
struct Held<'a>(&'a [u8], &'a Cell<Option<u64>>);

impl Bytes for Held<'_> {
    fn size(&self) -> io::Result<u64> { Ok(len64(self.0)) }
    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        if self.1.get().is_some_and(|missing| offset >= missing) {
            self.1.set(None);
            return Err(io::ErrorKind::NotFound.into());
        }
        let from = self.0.get(usize::try_from(offset).expect("small")..).unwrap_or_default();
        Ok(from[..size.min(from.len())].to_vec())
    }
}

fn program(bytes: &[u8]) -> io::Result<Arc<Program>> {
    Program::load(crate::claim::tag("a view").expect("cid"), bytes).map(Arc::new)
}

fn contents<'a>(program: &Arc<Program>, data: &'a [u8], missing: &'a Cell<Option<u64>>) -> Contents<'a> {
    Contents { src: Box::new(Held(data, missing)), program: Arc::clone(program), reading: Arc::default() }
}

const ABOUT: &str = r#"interface = 1\ngives = \"file\""#;

/// A program of these functions, saying this of itself.
fn made(about: &str, functions: &str) -> io::Result<Arc<Program>> {
    program(&wat::parse_str(format!(
        r#"(module (@custom "hk-view" "{about}")
            (import "hk" "read" (func $read (param i64 i32 i32) (result i32)))
            (import "hk" "size" (func $size (result i64)))
            (import "hk" "fail" (func $fail (param i32 i32)))
            (memory (export "memory") 1) {functions})"#
    )).expect("wat"))
}

/// Words that pack to about a fifth, as text does.
fn words(len: usize) -> Vec<u8> {
    let mut seed = 1_u32;
    let mut out = Vec::new();
    while out.len() < len {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        out.extend_from_slice(format!("{} ", seed >> 20).as_bytes());
    }
    out.truncate(len);
    out
}

#[test]
fn bzip2_is_one_file_of_all_its_runs_read_from_anywhere() {
    let data = words(9 << 20);
    let (first, second) = data.split_at(5 << 20);
    // Two runs, and what's no run after them
    let packed = [bzip2(first), bzip2(second), b"anything".to_vec()].concat();
    let program = program(BZ2).expect("program");
    assert_eq!(program.begins(), [(0, b"BZh".to_vec())]);
    let missing = Cell::new(Some(1 << 20));
    let bz2 = contents(&program, &packed, &missing);
    assert!(program.open(&Held(&packed, &Cell::new(None))).expect("open"));
    assert_eq!(bz2.size().expect_err("not all here").kind(), io::ErrorKind::NotFound);
    assert_eq!(bz2.size().expect("size"), len64(&data), "read again, once it is");
    for at in [0_usize, 8 << 20, (5 << 20) - 50, 3, 4 << 20, (9 << 20) - 10] {
        let read = bz2.read_at(u64::try_from(at).expect("small"), 100).expect("read");
        assert!(read == data[at..data.len().min(at.saturating_add(100))], "from {at}");
    }
    assert_eq!(bz2.read_at(len64(&data), 100).expect("past the end"), b"");
    assert_eq!(bz2.reading.ran.points(), 2, "to go back to: at 4 and 8 MiB");
}

#[test]
fn bzip2_cut_short_or_changed_is_an_error() {
    let program = program(BZ2).expect("program");
    let missing = Cell::new(None);
    let good = bzip2(&words(50_000));
    assert_eq!(contents(&program, &bzip2(b""), &missing).size().expect("empty"), 0);
    for cut in [good.len() - 1, good.len() / 2, 12] {
        let e = contents(&program, &good[..cut], &missing).size().expect_err("cut short");
        assert_eq!(e.to_string(), "bzip2 cut short", "at {cut}");
    }
    let mut changed = good;
    let middle = changed.len() / 2;
    changed[middle] ^= 1;
    assert!(contents(&program, &changed, &missing).size().is_err());
    for not in [&b"BZh9 and so on"[..], b"BZ", b"", b"words"] {
        assert!(!program.open(&Held(not, &missing)).expect("open"));
    }
}

/// What a program says or does wrong is an error, and stops it.
#[test]
fn a_program_that_s_wrong_is_stopped() {
    let missing = Cell::new(None);
    let ends = r#"(func (export "next") (result i64) i64.const 0)"#;
    let loads = |about: &str| made(about, ends).map(|_| ()).map_err(|e| e.to_string());
    assert!(loads(ABOUT).is_ok());
    for (about, why) in [
        (ABOUT.replace('1', "2"), "newer hk"),
        (ABOUT.replace("file", "sound"), "newer hk"),
        ("words".to_owned(), "TOML"),
        (format!(r#"{ABOUT}\nbegins = [{{ at = 0, hex = \"xy\" }}]"#), "no hex"),
    ] {
        assert!(loads(&about).expect_err("refused").contains(why), "{about}");
    }
    assert!(program(b"no program").is_err());
    assert!(program(&wat::parse_str("(module)").expect("wat")).expect_err("no section").to_string().contains("no `hk-view`"));

    let opens = |open: &str| made(ABOUT, &format!(r#"{ends} (func (export "open") (result i32) {open})"#)).expect("program").open(&Held(b"some bytes", &missing)).map_err(|e| e.to_string());
    assert_eq!(opens("i32.const 1"), Ok(true));
    assert_eq!(opens("(i64.eq (call $size) (i64.const 10))"), Ok(true));
    for (open, why) in [
        ("(loop $on (br $on)) i32.const 1", "too long"),
        ("unreachable", "unreachable"),
        ("(call $read (i64.const 0) (i32.const 65530) (i32.const 7))", "memory it hasn't got"),
        ("(call $read (i64.const 0) (i32.const -1) (i32.const -1))", "memory it hasn't got"),
        ("(drop (call $read (i64.const 0) (i32.const 0) (i32.const 4))) (call $fail (i32.const 0) (i32.const 4)) i32.const 1", "some"),
        ("(call $fail (i32.const -1) (i32.const 4)) i32.const 1", "a view failed"),
    ] {
        let said = opens(open).expect_err(open);
        assert!(said.contains(why), "{open}: {said}");
    }
    // More memory than it may have isn't given
    assert_eq!(opens("(i32.eq (memory.grow (i32.const 3000)) (i32.const -1))"), Ok(true));

    let gives = |next: &str| contents(&made(ABOUT, &format!(r#"(func (export "next") (result i64) {next})"#)).expect("program"), b"", &missing).size().map_err(|e| e.to_string());
    assert!(gives("i64.const 0xffffffff00000001").expect_err("no memory").contains("memory it hasn't got"));
    // One that never ends runs out, however much it gives
    let endless = made(ABOUT, r#"(func (export "next") (result i64) i64.const 0x10000)"#).expect("program");
    let mut running = Running::new(&endless, 1 << 16).expect("run");
    let ended = (0..100_000).find_map(|_| running.piece(&Held(b"", &missing), &endless).err()).expect("an end");
    assert!(ended.to_string().contains("too long"));
    // Nor is it given anything else to call
    let asks = program(&wat::parse_str(format!(r#"(module (@custom "hk-view" "{ABOUT}") (import "wasi_snapshot_preview1" "fd_write" (func (param i32))) (memory (export "memory") 1) {ends})"#)).expect("wat")).expect("program");
    assert!(asks.open(&Held(b"", &missing)).is_err());
}

/// One that keeps some of how it's got on out of its memory, and says
/// nothing of resuming, is run from its start to go back.
#[test]
fn a_program_is_gone_back_to_only_if_it_says_so() {
    let missing = Cell::new(None);
    // Each piece is 64 KiB of the next number, which is a global's
    let counts = r#"(global $n (mut i32) (i32.const 0)) (func (export "next") (result i64)
        (if (i32.eq (global.get $n) (i32.const 150)) (then (return (i64.const 0))))
        (memory.fill (i32.const 0) (global.get $n) (i32.const 65536))
        (global.set $n (i32.add (global.get $n) (i32.const 1)))
        i64.const 65536)"#;
    let counted = made(ABOUT, counts).expect("program");
    let given = contents(&counted, b"", &missing);
    assert_eq!(given.size().expect("size"), 150 << 16);
    assert_eq!(given.read_at(70 << 16, 1).expect("read"), [70]);
    assert_eq!(given.read_at(5 << 16, 1).expect("read"), [5]);
    assert_eq!(given.reading.ran.points(), 0);
}
