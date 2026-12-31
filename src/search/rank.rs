//! Puts the matches of a question in order.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::thread::{self, ScopedJoinHandle};

use rusqlite::{Connection, OptionalExtension, params_from_iter};

use super::{Filter, MAX_PAGE, Query};
use crate::embed::{self, Vector};
use crate::store::{self, Store};

/// The most wordings of one question that are searched.
const WORDINGS: usize = 4;
/// How far down each ranking is read at first.
const DEPTH: usize = 50;
/// How alike two vectors must be to count as a match by meaning.
const ALIKE: f32 = 0.25;
/// The most words of one wording that are searched.
const TERMS: usize = 64;
/// The most a recent item gains: enough to settle a close result and no more.
const RECENCY: f64 = 0.0005;
/// Every place that is a multiple of this is the next best command output's, where outputs
/// are ranked apart.
const RESERVED: usize = 3;
/// Words too common to search for.
const COMMON: &str = "a about an and any are as at be been but by can could did do does for from \
    had has have how i if in is it its me my of on or our should so some than that the their \
    them then there these they this those to us was we were what when where which who why will \
    with would you your";

/// A question and its rewordings, as words and as vectors.
pub(super) struct Asked {
    pub(super) terms: Vec<Vec<String>>,
    vectors: Vec<Vector>,
}

impl Asked {
    pub(super) fn new(q: &Query) -> Asked {
        let wordings: Vec<&str> = std::iter::once(&q.text)
            .chain(&q.rewordings)
            .take(WORDINGS)
            .map(String::as_str)
            .collect();
        Asked {
            terms: wordings.iter().map(|text| terms(text)).collect(),
            vectors: wordings.iter().filter_map(|t| embed::embed(t)).collect(),
        }
    }
}

/// The best matches, at least `end` of them if there are so many, and whether a ranking
/// was cut short, so that there may be others.
///
/// With `apart`, command output is ranked by itself, by keyword alone, and takes every
/// third place; the rest is ranked as if there were none. Output is long and has no meaning
/// to compare, so ranked with what was said it would hardly ever be seen.
///
/// The rankings are read `DEPTH` deep, and deeper only when that does not hold enough. What
/// a deeper reading adds goes after what was there before, so that a later page continues
/// an earlier one.
pub(super) fn best(
    store: &Store,
    asked: &Asked,
    filter: &Filter,
    end: usize,
    apart: bool,
) -> rusqlite::Result<(Vec<i64>, bool)> {
    let (mut said, mut printed) = (Ranked::default(), Ranked::default());
    let mut depth = DEPTH;
    loop {
        let (lists, printed_lists) = rankings(store, asked, filter, depth, apart)?;
        let said_cut = said.read(store.conn(), &lists, depth)?;
        let printed_cut = printed.read(store.conn(), &printed_lists, depth)?;
        let (cut, last) = (said_cut || printed_cut, depth >= MAX_PAGE);
        let ranked = interleave(
            (&said.ids, said_cut && !last),
            (&printed.ids, printed_cut && !last),
        );
        if ranked.len() > end || !cut || last {
            return Ok((ranked, cut));
        }
        depth *= 2;
    }
}

/// One list in order, as far as it has been read.
#[derive(Default)]
struct Ranked {
    ids: Vec<i64>,
    seen: HashSet<i64>,
}

impl Ranked {
    /// Adds what these rankings hold that is new, and says whether one was cut short.
    fn read(
        &mut self,
        conn: &Connection,
        lists: &[Vec<i64>],
        depth: usize,
    ) -> rusqlite::Result<bool> {
        for id in merge(conn, lists, &self.seen)? {
            self.seen.insert(id);
            self.ids.push(id);
        }
        Ok(lists.iter().any(|list| list.len() == depth))
    }
}

/// The two lists as one: the reserved places from the second, the others from the first, and
/// either from the other once it has run out. It stops where a list that was cut short has
/// run out, so that reading further never moves what is already placed.
fn interleave(
    (said, said_cut): (&[i64], bool),
    (printed, printed_cut): (&[i64], bool),
) -> Vec<i64> {
    let mut said = said.iter();
    let mut printed = printed.iter();
    let mut ranked = Vec::new();
    loop {
        let reserved = (ranked.len() + 1) % RESERVED == 0;
        let (first, cut, other) = match reserved {
            true => (&mut printed, printed_cut, &mut said),
            false => (&mut said, said_cut, &mut printed),
        };
        let next = match first.next() {
            Some(id) => Some(id),
            None if cut => None,
            None => other.next(),
        };
        match next {
            Some(&id) => ranked.push(id),
            None => return ranked,
        }
    }
}

/// Ranked lists of IDs, each best first.
type Lists = Vec<Vec<i64>>;

/// Every ranking, `depth` deep: one by meaning and one by keyword for each wording. With
/// `apart`, command output is ranked by keyword in lists of its own, which come second.
fn rankings(
    store: &Store,
    asked: &Asked,
    filter: &Filter,
    depth: usize,
    apart: bool,
) -> rusqlite::Result<(Lists, Lists)> {
    let (said, printed) = match apart {
        true => (Side::Said, Some(Side::Printed)),
        false => (Side::Both, None),
    };
    // Scoring every match takes tens of milliseconds a wording over many records, so each
    // reading has its own thread and connection while this one compares the vectors.
    thread::scope(|scope| {
        let by_words = |side: Side| {
            asked
                .terms
                .iter()
                .filter(|words| !words.is_empty())
                .map(|words| {
                    let file = store.file();
                    scope.spawn(move || {
                        by_keyword(&store::reader(file)?, words, filter, side, depth)
                    })
                })
                .collect::<Vec<_>>()
        };
        let said = by_words(said);
        let printed = printed.map(by_words).unwrap_or_default();
        let joined =
            |keyword: ScopedJoinHandle<'_, rusqlite::Result<Vec<i64>>>| match keyword.join() {
                Ok(list) => list,
                Err(panic) => std::panic::resume_unwind(panic),
            };
        // Output has no vector, so these are of what was said.
        let mut lists = by_meaning(store.conn(), &asked.vectors, filter, depth)?;
        for keyword in said {
            lists.push(joined(keyword)?);
        }
        let printed = printed
            .into_iter()
            .map(joined)
            .collect::<rusqlite::Result<_>>()?;
        Ok((lists, printed))
    })
}

/// Which items a keyword ranking is of.
#[derive(Clone, Copy)]
enum Side {
    Both,
    /// All but command output.
    Said,
    /// Command output alone.
    Printed,
}

impl Side {
    /// The condition on the word index alone, where `docs` is not joined. The `+` keeps
    /// SQLite from asking the index for one row at a time.
    fn of_rows(self) -> &'static str {
        match self {
            Side::Both => "",
            Side::Said => " AND +rowid NOT IN (SELECT id FROM docs WHERE kind = 'output')",
            Side::Printed => " AND +rowid IN (SELECT id FROM docs WHERE kind = 'output')",
        }
    }

    /// The condition on `docs d`.
    fn of_docs(self) -> &'static str {
        match self {
            Side::Both => "",
            Side::Said => " AND d.kind != 'output'",
            Side::Printed => " AND d.kind = 'output'",
        }
    }
}

/// The items of the rankings not already `seen`, best first.
fn merge(conn: &Connection, lists: &[Vec<i64>], seen: &HashSet<i64>) -> rusqlite::Result<Vec<i64>> {
    let mut scores: HashMap<i64, f64> = HashMap::new();
    for list in lists {
        for (position, id) in list.iter().enumerate() {
            if !seen.contains(id) {
                *scores.entry(*id).or_default() += 1.0 / (60.0 + position as f64);
            }
        }
    }
    let mut weigh = conn.prepare_cached(
        "SELECT superseded, julianday('now') - julianday(at), at FROM docs WHERE id = ?1",
    )?;
    let mut ranked = Vec::new();
    for (id, mut score) in scores {
        let found = weigh.query_row([id], |r| {
            Ok((
                r.get::<_, bool>(0)?,
                r.get::<_, Option<f64>>(1)?,
                r.get::<_, String>(2)?,
            ))
        });
        // Another process may have dropped it since it was ranked.
        let Some((superseded, age, at)) = found.optional()? else {
            continue;
        };
        if superseded {
            score *= 0.5;
        }
        // An item with no date gains nothing.
        score += age.map_or(0.0, |days| RECENCY * (-days.max(0.0) / 90.0).exp2());
        ranked.push((score, at, id));
    }
    ranked.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| (&b.1, b.2).cmp(&(&a.1, a.2)))
    });
    Ok(ranked.into_iter().map(|(_, _, id)| id).collect())
}

/// The matches in date order, at least `end` of them and one more if there are so many:
/// every item with one of the words, and the closest by meaning. Items with no date are last.
pub(super) fn by_date(
    store: &Store,
    asked: &Asked,
    filter: &Filter,
    end: usize,
    newest: bool,
) -> rusqlite::Result<Vec<i64>> {
    let conn = store.conn();
    let order = if newest { "DESC" } else { "ASC" };
    let mut found: HashMap<i64, String> = HashMap::new();
    for words in asked.terms.iter().filter(|words| !words.is_empty()) {
        let mut statement = conn.prepare(&format!(
            "SELECT d.id, d.at FROM docs_fts CROSS JOIN docs d ON d.id = docs_fts.rowid
             WHERE docs_fts MATCH ?{}
             ORDER BY d.at = '', d.at {order}, d.id {order} LIMIT {}",
            filter.sql,
            end + 1
        ))?;
        let values = std::iter::once(matching(words)).chain(filter.values.iter().cloned());
        let mut rows = statement.query(params_from_iter(values))?;
        while let Some(row) = rows.next()? {
            found.insert(row.get(0)?, row.get(1)?);
        }
    }
    let mut date = conn.prepare_cached("SELECT at FROM docs WHERE id = ?1")?;
    for id in by_meaning(conn, &asked.vectors, filter, DEPTH)?.concat() {
        if let Some(at) = date.query_row([id], |r| r.get(0)).optional()? {
            found.insert(id, at);
        }
    }
    let mut found: Vec<(i64, String)> = found.into_iter().collect();
    found.sort_by(|a, b| {
        let by_time = (&a.1, a.0).cmp(&(&b.1, b.0));
        let by_time = if newest { by_time.reverse() } else { by_time };
        a.1.is_empty().cmp(&b.1.is_empty()).then(by_time)
    });
    Ok(found.into_iter().map(|(id, _)| id).collect())
}

/// The words worth searching for: lower-case, without the common ones.
fn terms(text: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        let word = word.to_lowercase();
        if word.is_empty() || COMMON.split_whitespace().any(|common| common == word) {
            continue;
        }
        if !terms.contains(&word) {
            terms.push(word);
            if terms.len() == TERMS {
                break;
            }
        }
    }
    terms
}

/// What the keyword index is asked for. Words hold letters and digits only, so quoting them
/// leaves no query syntax.
fn matching(words: &[String]) -> String {
    let quoted: Vec<String> = words.iter().map(|word| format!("\"{word}\"")).collect();
    quoted.join(" OR ")
}

/// IDs holding any of the words, best first; equal matches newest first.
fn by_keyword(
    conn: &Connection,
    words: &[String],
    filter: &Filter,
    side: Side,
    depth: usize,
) -> rusqlite::Result<Vec<i64>> {
    let score = "bm25(docs_fts, 3.0, 1.0)";
    // `docs` rows are large and there can be a match in most of them. Without filters only
    // the leading matches are looked up; with them every match must be.
    let sql = if filter.sql.is_empty() {
        format!(
            "SELECT d.id FROM (SELECT rowid AS id, {score} AS score FROM docs_fts
                 WHERE docs_fts MATCH ?{} ORDER BY score, rowid DESC LIMIT {}) found
             CROSS JOIN docs d ON d.id = found.id
             ORDER BY found.score, d.at DESC, d.id DESC LIMIT {depth}",
            side.of_rows(),
            4 * depth
        )
    } else {
        format!(
            "SELECT d.id FROM docs_fts CROSS JOIN docs d ON d.id = docs_fts.rowid
             WHERE docs_fts MATCH ?{}{}
             ORDER BY {score}, d.at DESC, d.id DESC LIMIT {depth}",
            filter.sql,
            side.of_docs()
        )
    };
    let mut statement = conn.prepare(&sql)?;
    let values = std::iter::once(matching(words)).chain(filter.values.iter().cloned());
    statement
        .query_map(params_from_iter(values), |r| r.get(0))?
        .collect()
}

/// A match by meaning, ordered best last: likeness, then date, then ID.
type Likeness = (i32, [u8; 24], i64);

/// For each vector, the IDs alike enough, best first. Every vector is read once.
fn by_meaning(
    conn: &Connection,
    vectors: &[Vector],
    filter: &Filter,
    depth: usize,
) -> rusqlite::Result<Vec<Vec<i64>>> {
    if vectors.is_empty() {
        return Ok(Vec::new());
    }
    let mut lists: Vec<Vec<Likeness>> = vec![Vec::new(); vectors.len()];
    let mut statement = conn.prepare(&format!(
        "SELECT d.id, v.vec, d.at FROM doc_vectors v CROSS JOIN docs d ON d.id = v.doc_id
         WHERE 1{}",
        filter.sql
    ))?;
    let mut rows = statement.query(params_from_iter(&filter.values))?;
    while let Some(row) = rows.next()? {
        let stored = row.get_ref(1)?.as_blob()?;
        let mut date = [0; 24];
        for (to, from) in date.iter_mut().zip(row.get_ref(2)?.as_str()?.bytes()) {
            *to = from;
        }
        let id = row.get(0)?;
        for (list, vector) in lists.iter_mut().zip(vectors) {
            let alike = embed::similarity(vector, stored);
            if alike >= ALIKE {
                list.push(((alike * 1e6) as i32, date, id));
                if list.len() == 4 * depth {
                    list.select_nth_unstable_by_key(depth, |found| Reverse(*found));
                    list.truncate(depth);
                }
            }
        }
    }
    Ok(lists
        .into_iter()
        .map(|mut list| {
            list.sort_unstable_by_key(|found| Reverse(*found));
            list.truncate(depth);
            list.into_iter().map(|(_, _, id)| id).collect()
        })
        .collect())
}
