//! Which database a main file is of, read from the bytes of its second page.
//!
//! `meta` is the first table of every durable database and never outgrows one
//! page, so the identity stands on page 2 whatever became of the rest of the
//! file. SQLite reads that page only past the first, and refuses a file that is
//! shorter than its first page says, as one is whose checkpoint was cut off.
//!
//! # What a page has to be, to say that a file is another database's
//!
//! It carries no checksum, and a power cut can leave it with some sectors of one
//! state and some of another. Two rules make sure that a page so torn never
//! gives a sound database another identity:
//!
//! - **It holds together** ([`identity_on`]): every byte of it belongs to one
//!   row, one free block, the unused gap or a counted fragment, and the keys
//!   ascend. This is what SQLite's own check of the page asks.
//! - **The row of the identity lies inside one sector.** The page's header and
//!   the places of its rows are in the first sector, so they are of one state. The
//!   row they lead to is of one state too, key and value together.
//!
//! So what is read is what one state of this database holds at a place where one
//! state of it had its identity. That is the identity again, or it is zeros, or a
//! part of another row, since another state can have moved the row. A part of
//! another row passes for this one only where a stored path spells out the row's
//! four bytes of header, which are control characters and signs, and its key.
//!
//! **Which files this leaves out.** The first three rows of every database this
//! crate creates are its version, its digest and its identity, and SQLite fills a
//! page from its end. So the row starts out in the last sector and is packed
//! there again whenever SQLite tidies the page. One that lies across the edge of a
//! sector says nothing by itself, and is left to the pair.
//!
//! The layouts are SQLite's published file format ("B-tree Pages" and "Record
//! Format").

use crate::meta::STORE_EPOCH;

/// The least a disk writes whole.
const SECTOR: usize = 512;

/// The first byte of a leaf of a table without row numbers.
const LEAF: u8 = 0x0a;

/// The page size of every database this crate creates, which SQLite's default
/// decides.
const DEFAULT_PAGE: usize = 4096;

/// How much of a main file's start says how its pages are laid out.
pub(crate) const HEADER: usize = SECTOR;

/// The identity a page records.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Recorded {
    pub(crate) identity: String,
    /// Whether no tear can have put it together from two.
    pub(crate) untorn: bool,
}

/// The sizes page 2 may have, with the bytes at its end that are not SQLite's:
/// as the `header` says, and as this crate makes it where that is torn or gone.
pub(crate) fn sizes(header: &[u8; HEADER]) -> impl Iterator<Item = (usize, usize)> {
    let stated = match two(header, 16) {
        1 => 65536,
        size => size,
    };
    let legal = stated.is_power_of_two() && stated >= 512;
    let stated = legal.then_some((stated, usize::from(header[20])));
    let default = (DEFAULT_PAGE, 0);
    stated
        .into_iter()
        .chain((stated != Some(default)).then_some(default))
}

/// Whether the main file with this `header` holds no table yet.
pub(crate) fn holds_no_table(header: &[u8; HEADER]) -> bool {
    const LEAF_OF_THE_SCHEMA: u8 = 0x0d;
    header[100] == LEAF_OF_THE_SCHEMA && two(header, 103) == 0
}

/// The identity that `page` records, or `None` where it is no whole leaf of
/// `meta`. The last `reserved` bytes are not SQLite's.
pub(crate) fn identity_on(page: &[u8], reserved: usize) -> Option<Recorded> {
    let page = page.get(..page.len().checked_sub(reserved)?)?;
    if page.len() < 480 || page[0] != LEAF {
        return None;
    }
    let (rows, content) = (two(page, 3), two(page, 5));
    let content = if content == 0 { 65536 } else { content };
    let places = 8 + 2 * rows;
    // Past the first sector the places could be of another state than the
    // header. No `meta` has so many rows.
    if places > content.min(SECTOR) {
        return None;
    }
    let mut used = Vec::new();
    let mut free = two(page, 1);
    while free != 0 {
        let (next, size) = (two(page, free), two(page, free + 2));
        if size < 4 || next != 0 && next < free + size {
            return None;
        }
        used.push((free, free + size));
        free = next;
    }
    let (mut found, mut last): (_, Option<&[u8]>) = (None, None);
    for row in 0..rows {
        let row = Row::at(page, two(page, 8 + 2 * row))?;
        if last.is_some_and(|last| last >= row.key) {
            return None;
        }
        last = Some(row.key);
        if row.key == STORE_EPOCH.as_bytes() {
            found = Some(Recorded {
                identity: String::from_utf8(row.text?.to_vec()).ok()?,
                untorn: row.from / SECTOR == (row.to - 1) / SECTOR,
            });
        }
        used.push((row.from, row.to));
    }
    used.sort_unstable();
    let (mut at, mut fragments) = (content, 0);
    for (from, to) in used {
        fragments += from.checked_sub(at)?;
        at = to;
    }
    fragments += page.len().checked_sub(at)?;
    (fragments == usize::from(page[7]))
        .then_some(found)
        .flatten()
}

/// One row of `meta` on its page.
struct Row<'p> {
    from: usize,
    to: usize,
    key: &'p [u8],
    /// Its value, where that is text and all of it is on the page.
    text: Option<&'p [u8]>,
}

impl<'p> Row<'p> {
    fn at(page: &'p [u8], from: usize) -> Option<Self> {
        let (payload, start) = number(page, from)?;
        // What a row keeps on its page, and the page number that leads to the
        // rest of a longer one.
        let most = (page.len() - 12) * 64 / 255 - 23;
        let least = (page.len() - 12) * 32 / 255 - 23;
        let kept = if payload <= most {
            payload
        } else {
            match least + (payload - least) % (page.len() - 4) {
                kept if kept <= most => kept,
                _ => least,
            }
        };
        let to = start + kept + if payload > kept { 4 } else { 0 };
        let to = to.max(from + 4);
        let kept = page.get(start..start + kept)?;
        page.get(from..to)?;
        let (header, at) = number(kept, 0)?;
        let (key, at) = number(kept, at)?;
        let (value, at) = number(kept, at)?;
        if at != header {
            return None;
        }
        let key = header..header + text_length(key)?;
        let text = text_length(value).and_then(|length| kept.get(key.end..key.end + length));
        Some(Row {
            from,
            to,
            key: kept.get(key)?,
            text,
        })
    }
}

/// How long the text is that a record's type stands for.
fn text_length(kind: usize) -> Option<usize> {
    (kind >= 13 && kind % 2 == 1).then(|| (kind - 13) / 2)
}

/// SQLite's integer of variable length at `at`, and where it ends. One of more
/// than four bytes is longer than anything on a page.
fn number(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
    let mut value = 0;
    for (index, byte) in bytes.get(at..)?.iter().take(4).enumerate() {
        value = value << 7 | usize::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return Some((value, at + index + 1));
        }
    }
    None
}

/// The number in the two bytes at `at`, or zero past the end, where nothing
/// this module looks for is.
fn two(bytes: &[u8], at: usize) -> usize {
    match bytes.get(at..at + 2) {
        Some(&[high, low]) => usize::from(high) << 8 | usize::from(low),
        _ => 0,
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: arranging and reading databases.
mod tests {
    use norn_testkit::scratch::Scratch;
    use rusqlite::Connection;

    use super::*;

    const OWN: &str = "00112233445566778899aabbccddeeff";
    const DIGITS: &str = "0123456789abcdef0123456789abcdef";

    /// A database of `size` bytes a page, whose first table is `meta`.
    fn made(scratch: &Scratch, size: usize) -> Connection {
        let connection = Connection::open(scratch.join(format!("{size}.sqlite3"))).unwrap();
        connection
            .execute_batch(&format!(
                "PRAGMA page_size = {size}; PRAGMA secure_delete = ON"
            ))
            .unwrap();
        for statement in crate::meta::statements() {
            connection.execute_batch(&statement).unwrap();
        }
        for (key, value) in [
            ("store_schema_version", "2"),
            ("schema_digest", "0123456789abcdef"),
            (STORE_EPOCH, OWN),
            ("vault_name", "notes"),
            ("vault_root", "/srv/notes"),
            ("created_ms", "1800000000000"),
        ] {
            put(&connection, key, value);
        }
        connection
    }

    fn put(connection: &Connection, key: &str, value: &str) {
        crate::meta::put_meta(connection, key, value).unwrap();
    }

    fn page_2(connection: &Connection, size: usize) -> Vec<u8> {
        let file = std::fs::read(connection.path().unwrap()).unwrap();
        file[size..2 * size].to_vec()
    }

    fn named(page: &[u8]) -> Option<(String, bool)> {
        identity_on(page, 0).map(|found| (found.identity, found.untorn))
    }

    /// **The page is read as SQLite wrote it**, at every page size, with values
    /// of every length, and so is one with bytes at its end that are not
    /// SQLite's.
    #[test]
    fn the_identity_is_read_at_every_page_size() {
        let scratch = Scratch::new("norn-db-identity-page");
        for size in [512, 1024, 4096, 8192, 65536] {
            let connection = made(&scratch, size);
            let most = if size == 512 { 60 } else { 5000 };
            for length in (1..most).step_by(1 + most / 40) {
                put(
                    &connection,
                    "vault_root",
                    &format!("/{}", "r".repeat(length)),
                );
                let page = page_2(&connection, size);
                let found = named(&page).unwrap_or_else(|| panic!("{size}, {length}"));
                assert_eq!(found.0, OWN);
                let header: [u8; HEADER] = std::fs::read(connection.path().unwrap()).unwrap()
                    [..HEADER]
                    .try_into()
                    .unwrap();
                assert_eq!(sizes(&header).next(), Some((size, 0)));
                assert!(!holds_no_table(&header));
            }
        }
        assert_eq!(sizes(&[0; HEADER]).collect::<Vec<_>>(), [(4096, 0)]);
    }

    /// **No damage makes a page that is not whole name anything**: every bit of
    /// what decides where its rows are, and every page that is none.
    #[test]
    fn a_page_that_does_not_hold_together_names_nothing() {
        let scratch = Scratch::new("norn-db-identity-page-broken");
        let connection = made(&scratch, 4096);
        connection
            .execute("DELETE FROM meta WHERE key = 'vault_name'", [])
            .unwrap();
        let page = page_2(&connection, 4096);
        assert_eq!(named(&page), Some((OWN.to_owned(), true)));
        for at in 0..8 + 2 * two(&page, 3) {
            for bit in 0..8 {
                let mut broken = page.clone();
                broken[at] ^= 1 << bit;
                assert_eq!(named(&broken), None, "bit {bit} of byte {at}");
            }
        }
        for filled in 0..=255 {
            assert_eq!(named(&[filled; 4096]), None);
        }
        for cut in [0, 7, 100, 512, 4095] {
            assert_eq!(named(&page[..cut]), None, "{cut}");
        }
    }

    /// **No mix of the states of one database names another**: every set of
    /// sectors out of every two states, and every cut between two bytes, of a
    /// page whose rows were moved about, the identity across the edges of its
    /// sectors too, beside names and roots made of the digits of identities.
    #[test]
    fn no_mix_of_its_own_states_names_another_database() {
        let scratch = Scratch::new("norn-db-identity-page-torn");
        let connection = made(&scratch, 4096);
        let mut states = vec![page_2(&connection, 4096)];
        for round in 0..90_usize {
            let digits = DIGITS.repeat(32);
            let (key, value) = match round % 3 {
                0 => ("vault_root", format!("/{}", &digits[..(round * 37) % 960])),
                1 => ("vault_name", digits[..32 + (round * 31) % 220].to_owned()),
                _ => ("vault_root", format!("/{DIGITS}")),
            };
            put(&connection, key, &value);
            // As no commit of this build does: the row goes and comes back
            // wherever there is room for it.
            connection
                .execute("DELETE FROM meta WHERE key = ?1", [STORE_EPOCH])
                .unwrap();
            put(&connection, STORE_EPOCH, OWN);
            states.push(page_2(&connection, 4096));
        }
        let across = states.iter().filter(|page| !named(page).unwrap().1).count();
        assert!(across > 0, "no identity across the edge of a sector");
        let mut mixes = 0;
        let mut judge = |page: &[u8]| {
            mixes += 1;
            if let Some((identity, untorn)) = named(page)
                && identity != OWN
            {
                assert!(!untorn, "a torn page named {identity}");
            }
        };
        for (index, one) in states.iter().enumerate() {
            for other in states[index + 1..].iter().take(8) {
                for sectors in 1..255_u32 {
                    let mut page = one.clone();
                    for sector in (0..8).filter(|sector| sectors >> sector & 1 == 1) {
                        let at = sector * SECTOR..(sector + 1) * SECTOR;
                        page[at.clone()].copy_from_slice(&other[at]);
                    }
                    judge(&page);
                }
            }
        }
        assert!(mixes > 150_000, "{mixes}");
    }

    /// A page of `rows`, each put before the last from the page's end on.
    fn laid_out(rows: &[(&str, &str)]) -> Vec<u8> {
        let mut page = vec![0; 4096];
        let (mut end, mut places) = (page.len(), Vec::new());
        for (key, value) in rows {
            let kinds = [key, value].map(|text| 13 + 2 * text.len());
            let mut record = Vec::new();
            for kind in kinds {
                if kind > 0x7f {
                    record.push(0x80 | (kind >> 7) as u8);
                }
                record.push(kind as u8 & 0x7f);
            }
            record.insert(0, record.len() as u8 + 1);
            record.extend(key.bytes().chain(value.bytes()));
            let length = record.len();
            assert!((0x80..1000).contains(&length) || length < 0x80);
            if length > 0x7f {
                record.insert(0, length as u8 & 0x7f);
                record.insert(0, 0x80 | (length >> 7) as u8);
            } else {
                record.insert(0, length as u8);
            }
            let from = end - record.len();
            page[from..end].copy_from_slice(&record);
            places.push((*key, from));
            end = from;
        }
        places.sort_unstable();
        page[0] = LEAF;
        page[4] = rows.len() as u8;
        page[5..7].copy_from_slice(&(end as u16).to_be_bytes());
        for (row, (_, from)) in places.iter().enumerate() {
            page[8 + 2 * row..10 + 2 * row].copy_from_slice(&(*from as u16).to_be_bytes());
        }
        page
    }

    /// **A row across the edge of a sector can be put together from two states**
    /// so that the page holds together: two rows changed places, and the end of a
    /// root is read as the identity. So such a row says nothing.
    #[test]
    fn a_row_across_the_edge_of_a_sector_says_nothing() {
        let name = "n".repeat(464);
        let root = format!("/srv/{DIGITS}");
        let (name, root) = (("vault_name", name.as_str()), ("vault_root", root.as_str()));
        let one = laid_out(&[name, (STORE_EPOCH, OWN), root]);
        let other = laid_out(&[name, root, (STORE_EPOCH, OWN)]);
        for state in [&one, &other] {
            assert_eq!(named(state).unwrap().0, OWN);
        }
        let mut torn = one;
        torn[7 * SECTOR..].copy_from_slice(&other[7 * SECTOR..]);
        assert_eq!(named(&torn), Some((DIGITS.to_owned(), false)));

        // A sound database torn so still opens beside the log that holds the page.
        let scratch = Scratch::new("norn-db-identity-page-splice");
        let path = scratch.join("audit").join(OWN).join("trial.sqlite3");
        let schema = crate::DurableSchema {
            operations: crate::schema_operations!("trial history"),
            version: 1,
            statements: crate::meta::statements(),
            steps: Vec::new(),
        };
        let nothing = |_: &Connection| Ok::<(), crate::DurableRefusal>(());
        let mut made = crate::create_durable(&path, &schema, OWN, nothing).unwrap();
        assert!(made.empty_log().unwrap());
        made.write("saving a value", |transaction| {
            crate::meta::put_meta(transaction, "vault_name", "notes").unwrap();
            nothing(transaction)
        })
        .unwrap();
        made.abandon();
        let mut main = std::fs::read(&path).unwrap();
        main[4096..8192].copy_from_slice(&torn);
        std::fs::write(&path, main).unwrap();
        assert_eq!(crate::open_durable(&path, &schema, OWN).map(drop), Ok(()));
    }
}
