//! Read the job index from its end. The index only grows, and most lookups want a recent job.
use memchr::{memchr, memmem, memrchr};
use serde_json::Value;
use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom};

const BLOCK: u64 = 64 * 1024;
const MAX_BLOCK: u64 = 1024 * 1024;

/// The last row that `wanted` accepts. Such a row must hold `text` in one of its strings:
/// only rows that can hold it are parsed. An empty `text` occurs in every row.
/// Rows that are not JSON are skipped, for example a half-written last row.
pub(super) fn last(
    file: impl Read + Seek,
    text: &str,
    wanted: impl FnMut(&Value) -> bool,
) -> Result<Option<Value>> {
    scan(file, BLOCK, text, wanted)
}

fn scan(
    mut file: impl Read + Seek,
    mut size: u64,
    text: &str,
    mut wanted: impl FnMut(&Value) -> bool,
) -> Result<Option<Value>> {
    let text = memmem::Finder::new(text);
    // Without an escape, a JSON string is stored as it is. Only the parser can read an escape.
    let relevant = |s: &[u8]| text.find(s).is_some() || memchr(b'\\', s).is_some();
    // Rows that another process appends from now on are not part of this scan.
    let mut end = file.seek(SeekFrom::End(0))?;
    let mut block = Vec::new();
    while end > 0 {
        let start = end.saturating_sub(size);
        file.seek(SeekFrom::Start(start))?;
        block.clear();
        // The block is short if another process has cut the file.
        file.by_ref().take(end - start).read_to_end(&mut block)?;
        // The first row can begin before this block. Then the next block holds all of it.
        let first = match start {
            0 => 0,
            _ => memchr(b'\n', &block).map_or(block.len(), |i| i + 1),
        };
        let rows = &block[first..];
        if relevant(rows) || str::from_utf8(rows).is_err() {
            let mut left = Some(rows);
            while let Some(part) = left {
                let newline = memrchr(b'\n', part);
                left = newline.map(|i| &part[..i]);
                let row = &part[newline.map_or(0, |i| i + 1)..];
                let row = str::from_utf8(row).map_err(|_| {
                    Error::new(ErrorKind::InvalidData, "stream did not contain valid UTF-8")
                })?;
                if relevant(row.as_bytes())
                    && let Ok(value) = serde_json::from_str(row)
                    && wanted(&value)
                {
                    return Ok(Some(value));
                }
            }
        }
        size = if rows.is_empty() {
            size * 2
        } else {
            (size * 4).min(MAX_BLOCK)
        };
        end = start + first as u64;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Cursor};

    /// Counts the bytes that a scan reads. `change` can edit the file before each block.
    struct Index<F: FnMut(&mut Vec<u8>)> {
        data: Cursor<Vec<u8>>,
        read: usize,
        change: F,
    }

    impl<F: FnMut(&mut Vec<u8>)> Read for Index<F> {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
            let n = self.data.read(buf)?;
            self.read += n;
            Ok(n)
        }
    }

    impl<F: FnMut(&mut Vec<u8>)> Seek for Index<F> {
        fn seek(&mut self, to: SeekFrom) -> Result<u64> {
            if matches!(to, SeekFrom::Start(_)) {
                (self.change)(self.data.get_mut());
            }
            self.data.seek(to)
        }
    }

    fn index<F: FnMut(&mut Vec<u8>)>(data: impl Into<Vec<u8>>, change: F) -> Index<F> {
        Index {
            data: Cursor::new(data.into()),
            read: 0,
            change,
        }
    }

    fn row(id: &str, n: usize) -> String {
        format!("{{\"id\":\"{id}\",\"host\":\"w1\",\"n\":{n}}}\n")
    }

    /// The former reader: parse every row from the start, then take the last match.
    fn forward(data: &[u8], id: &str) -> Result<Option<Value>> {
        let mut rows = Vec::new();
        for line in data.lines() {
            if let Ok(value) = serde_json::from_str::<Value>(&line?) {
                rows.push(value);
            }
        }
        Ok(rows
            .into_iter()
            .rev()
            .find(|r| id.is_empty() || r["id"] == id))
    }

    #[test]
    fn every_block_size_gives_the_result_of_a_forward_scan() {
        let long = row(&"x".repeat(150), 9);
        let files = [
            String::new(),
            "\n".into(),
            "\n\n\n".into(),
            row("a", 1),
            row("a", 1).trim_end().into(),
            // The newest of several rows with one ID wins.
            [row("a", 1), row("b", 2), row("a", 3), row("c", 4)].concat(),
            // A half-written last row, alone and with a later append on the same line.
            [&row("a", 1), &row("a", 2)[..15]].concat(),
            [&row("a", 1), &row("a", 2)[..15], &row("a", 3), &row("b", 4)].concat(),
            [row("a", 1), row("b", 2)].concat().replace('\n', "\r\n"),
            [
                &row("a", 1),
                "\n\r\n not json\n[]\n7\n\"a\"\n",
                &row("b", 2),
            ]
            .concat(),
            format!("{}{long}{}{long}", row("a", 1), row("b", 2)),
            // An escaped ID does not contain the wanted text.
            [row("b", 1), row("\\u0061", 2), row("\\n", 3)].concat(),
            [row("a", 1), row("é", 2), row("тест", 3)].concat(),
        ];
        for file in &files {
            for id in ["", "a", "b", "é", "тест", "\n", "absent"] {
                let expected = forward(file.as_bytes(), id).unwrap();
                for size in 1..=file.len() as u64 + 1 {
                    let found = scan(Cursor::new(file), size, id, |r| {
                        id.is_empty() || r["id"] == id
                    });
                    assert_eq!(found.unwrap(), expected, "size={size} id={id:?} {file:?}");
                }
            }
        }
    }

    #[test]
    fn invalid_utf8_fails_a_scan_that_reaches_it() {
        let file = [row("a", 1).as_bytes(), b"\xff\n", row("b", 2).as_bytes()].concat();
        for size in 1..=file.len() as u64 + 1 {
            let find = |id: &str| scan(Cursor::new(&file), size, id, |r| r["id"] == id);
            for id in ["a", "absent"] {
                let error = find(id).unwrap_err();
                assert_eq!(
                    error.to_string(),
                    forward(&file, id).unwrap_err().to_string()
                );
            }
            // The former reader failed here too. A newer row does not depend on an older one.
            assert_eq!(find("b").unwrap().unwrap()["n"], 2);
        }
    }

    #[test]
    fn a_lookup_parses_only_rows_that_can_match() {
        let file: String = (0..50_000).map(|n| row(&format!("job-{n}"), n)).collect();
        let cost = |id: &str| {
            let mut source = index(file.as_str(), |_| {});
            let mut parsed = 0;
            let found = last(&mut source, id, |r| {
                parsed += 1;
                id.is_empty() || r["id"] == id
            });
            (found.unwrap().map(|r| r["n"].clone()), parsed, source.read)
        };
        for newest in ["job-49999", ""] {
            assert_eq!(cost(newest), (Some(49_999.into()), 1, BLOCK as usize));
        }
        let (found, parsed, read) = cost("job-00");
        assert_eq!((found, parsed), (None, 0));
        assert!(read < file.len() * 11 / 10, "{read} of {}", file.len());
        // This ID is also a part of ten newer ones.
        let (found, parsed, _) = cost("job-4000");
        assert_eq!((found, parsed), (Some(4000.into()), 11));
    }

    #[test]
    fn a_huge_row_is_not_read_again_for_each_block() {
        let file = [row("a", 0), row(&"x".repeat(8 << 20), 1), row("b", 2)].concat();
        let mut source = index(file.as_str(), |_| {});
        let found = last(&mut source, "a", |r| r["id"] == "a").unwrap();
        assert_eq!(found.unwrap()["n"], 0);
        assert!(source.read < file.len() * 4, "{}", source.read);
    }

    #[test]
    fn a_scan_survives_an_append_and_a_cut() {
        let file: String = (0..40).map(|n| row("a", n)).collect();
        for size in 1..file.len() as u64 {
            let mut left = 0;
            let mut source = index(file.as_str(), |data| data.extend(row("a", 99).bytes()));
            let found = scan(&mut source, size, "a", |r| {
                left += 1;
                r["n"] == 0
            });
            // Each row is seen once, and the appended ones are not.
            assert_eq!((found.unwrap().unwrap()["n"].clone(), left), (0.into(), 40));

            // Another process leaves the first ten rows and a part of the next one.
            let keep = file.len() / 4 + 5;
            let mut blocks = 0;
            let mut source = index(file.as_str(), |data| {
                blocks += 1;
                if blocks == 2 {
                    data.truncate(keep);
                }
            });
            let found = scan(&mut source, size, "a", |r| r["n"].as_u64() < Some(10));
            assert_eq!(found.unwrap().unwrap()["n"], 9, "size={size}");
        }
    }
}
