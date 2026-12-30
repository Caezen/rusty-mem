//! The SQL conditions a query puts on the items.

use rusqlite::Connection;

use super::{Query, files};
use crate::store::projects_called;

/// SQL conditions on `docs d`, with their values.
pub(super) struct Filter {
    pub(super) sql: String,
    pub(super) values: Vec<String>,
}

/// `None` when nothing could match.
pub(super) fn filter(conn: &Connection, q: &Query) -> rusqlite::Result<Option<Filter>> {
    let mut sql = String::new();
    let mut values = Vec::new();
    if let Some(project) = &q.project {
        let ids = projects_called(conn, project)?;
        if ids.is_empty() {
            return Ok(None);
        }
        let ids: Vec<String> = ids.iter().map(i64::to_string).collect();
        sql += &format!(" AND d.project_id IN ({})", ids.join(", "));
    }
    if !q.kinds.is_empty() {
        let marks = vec!["?"; q.kinds.len()].join(", ");
        sql += &format!(" AND d.kind IN ({marks})");
        values.extend(q.kinds.iter().cloned());
    }
    let conditions = [
        (&q.since, " AND substr(d.at, 1, 10) >= ?"),
        (&q.until, " AND d.at != '' AND substr(d.at, 1, 10) <= ?"),
    ];
    for (value, condition) in conditions {
        if let Some(value) = value {
            sql += condition;
            values.push(value.clone());
        }
    }
    if let Some(file) = &q.file {
        let Some(file) = files::wanted_file(file) else {
            return Ok(None);
        };
        sql += files::ABOUT;
        values.extend(files::about_values(&file));
    }
    Ok(Some(Filter { sql, values }))
}
