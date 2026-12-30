//! What is about a file: the records with its path, the summaries of the chats that
//! changed it and the findings that name it.

use rusqlite::Connection;

use super::{Hit, load};

/// Longer than any path.
const MAX_PATH: usize = 1000;

/// A path as it is compared: `records_by_path` is an index on this expression.
macro_rules! path {
    () => {
        r"lower(replace(r.path, '\', '/'))"
    };
}

/// The records `records_by_path` holds. A query must ask for no more to be able to use it.
macro_rules! changes {
    () => {
        "r.path IS NOT NULL AND r.kind = 'file_change' AND "
    };
}

/// The summaries whose records hold a change to the file the condition that follows names.
macro_rules! covering {
    () => {
        "FROM records r CROSS JOIN summaries m ON m.session_id = r.session_id
             AND m.to_record >= r.id AND m.from_record < r.id
         WHERE "
    };
}

/// The path is the wanted one, or ends with it after a `/`. Takes three values.
macro_rules! ends {
    () => {
        concat!(
            "(",
            path!(),
            " = ? OR substr(",
            path!(),
            ", -length(?)) = ?)"
        )
    };
}

/// A condition on `docs d` that keeps what is about one file. Its values are `about_values`.
pub(super) const ABOUT: &str = concat!(
    " AND (d.src = 'record' AND d.src_id IN
          (SELECT r.id FROM records r WHERE ",
    changes!(),
    ends!(),
    ") OR d.src = 'summary' AND d.src_id IN (SELECT m.id ",
    covering!(),
    changes!(),
    ends!(),
    ") OR d.src = 'finding' AND d.src_id IN
          (SELECT r.finding_id FROM finding_files r WHERE ",
    ends!(),
    "))"
);

/// The items about a full path, looked up in `records_by_path` and `finding_files_by_path`:
/// findings first, since they say what the changes were about, then newest first.
pub(super) const HISTORY: &str = concat!(
    "SELECT d.id, d.at, 1 FROM records r CROSS JOIN docs d ON d.src = 'record' AND d.src_id = r.id
     WHERE ",
    changes!(),
    path!(),
    " = ?1
     UNION SELECT d.id, d.at, 1 FROM (SELECT m.id ",
    covering!(),
    changes!(),
    path!(),
    " = ?1) found CROSS JOIN docs d ON d.src = 'summary' AND d.src_id = found.id
     UNION SELECT d.id, d.at, 0 FROM finding_files r
     CROSS JOIN docs d ON d.src = 'finding' AND d.src_id = r.finding_id
     WHERE ",
    path!(),
    " = ?1
     ORDER BY 3, 2 DESC, 1 DESC LIMIT ?2"
);

/// A file as it was asked for, in the form stored paths are compared in: forward slashes and
/// lower-case ASCII. `None` if it names no file.
pub fn wanted_file(file: &str) -> Option<String> {
    let mut file = file.trim().replace('\\', "/").to_ascii_lowercase();
    while let Some(rest) = file.strip_prefix("./") {
        file = rest.to_string();
    }
    let file = file.trim_end_matches('/');
    (!file.is_empty() && file.chars().count() <= MAX_PATH).then(|| file.to_string())
}

/// The values of `ABOUT`.
pub(super) fn about_values(wanted: &str) -> Vec<String> {
    let end = format!("/{}", wanted.trim_start_matches('/'));
    let one = [wanted.to_string(), end.clone(), end];
    one.iter().chain(&one).chain(&one).cloned().collect()
}

/// The items about the file at this full path: findings first, then newest first.
pub fn file_history(conn: &Connection, path: &str, limit: usize) -> rusqlite::Result<Vec<Hit>> {
    let Some(path) = wanted_file(path) else {
        return Ok(Vec::new());
    };
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let ids = conn
        .prepare_cached(HISTORY)?
        .query_map((path, limit), |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let mut hits = Vec::new();
    for id in ids {
        hits.extend(load(conn, id, &[])?.map(|found| found.hit));
    }
    Ok(hits)
}

/// What earlier chats, other than the chat `session`, have to say of the file at this full
/// path: the findings that name it, then the summaries of the chats that changed it, each
/// newest first. A change record says nothing by itself; these do. A summary is left out
/// where a finding made with it is listed. Only the file's newest changes are looked at for
/// summaries, so that a much-changed file costs no more.
pub fn file_summaries(
    conn: &Connection,
    path: &str,
    session: &str,
    limit: usize,
    mut keep: impl FnMut(&str) -> bool,
) -> rusqlite::Result<Vec<Hit>> {
    let Some(path) = wanted_file(path) else {
        return Ok(Vec::new());
    };
    let mut ids: Vec<i64> = Vec::new();
    // The summaries the findings listed were made with.
    let mut covered: Vec<i64> = Vec::new();
    for (sql, findings) in [(FINDINGS, true), (SUMMARIES, false)] {
        // Looked at one by one, so that those passed over leave room for older ones.
        let mut statement = conn.prepare_cached(sql)?;
        let mut rows = statement.query((&path, session))?;
        while ids.len() < limit
            && let Some(row) = rows.next()?
        {
            let (id, summary) = (row.get(0)?, row.get(2)?);
            let said = ids.contains(&id) || !findings && covered.contains(&summary);
            if !said && keep(&row.get::<_, String>(1)?) {
                ids.push(id);
                covered.push(summary);
            }
        }
    }
    let mut hits = Vec::new();
    for id in ids {
        hits.extend(load(conn, id, &[])?.map(|found| found.hit));
    }
    Ok(hits)
}

/// Each row is an item, the folder of its chat and the summary it is or was made with.
const FINDINGS: &str = concat!(
    "SELECT d.id, s.cwd, f.summary_id FROM finding_files r
     CROSS JOIN findings f ON f.id = r.finding_id
     CROSS JOIN sessions s ON s.id = f.session_id
     CROSS JOIN docs d ON d.src = 'finding' AND d.src_id = f.id
     WHERE ",
    path!(),
    " = ?1 AND s.session_id IS NOT ?2
     ORDER BY d.at DESC, d.id DESC"
);

/// Looks back over the newest 300 changes.
const SUMMARIES: &str = concat!(
    "SELECT d.id, s.cwd, found.id FROM (SELECT DISTINCT m.id, m.session_id FROM
         (SELECT r.session_id, r.id FROM records r
          WHERE r.path IS NOT NULL AND r.kind = 'file_change' AND ",
    path!(),
    " = ?1 AND r.session_id IS NOT (SELECT id FROM sessions WHERE session_id = ?2)
          ORDER BY r.at DESC LIMIT 300) r
         CROSS JOIN summaries m ON m.session_id = r.session_id
             AND m.to_record >= r.id AND m.from_record < r.id) found
     CROSS JOIN docs d ON d.src = 'summary' AND d.src_id = found.id
     CROSS JOIN sessions s ON s.id = found.session_id
     ORDER BY d.at DESC, d.id DESC"
);
