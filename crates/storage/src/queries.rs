//! Parameterized authorization-scoped storage queries.

use crate::error::StorageError;
use rusqlite::{Connection, named_params};
use tuya_domain::{ChannelId, DisplayName, HomeId, UserId};

/// Channel record visible to a principal under a single home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedChannel {
    pub id: ChannelId,
    pub name: DisplayName,
    pub room_id: Option<String>,
    pub value_json: Option<String>,
    pub observed_ms: Option<i64>,
    pub revision: Option<i64>,
    pub may_control: bool,
}

const AUTHORIZED_CHANNELS_SQL: &str = "
SELECT c.id, c.name, c.room_id, o.value_json, o.observed_ms, o.revision,
       CASE WHEN h.owner_id = :uid OR m.role IN ('admin','member')
              OR (m.role = 'guest' AND g.access = 'control')
            THEN 1 ELSE 0 END AS may_control
FROM homes AS h
JOIN channels AS c ON c.home_id = h.id
LEFT JOIN members AS m ON m.home_id = h.id AND m.user_id = :uid
  AND (m.expires_ms IS NULL OR m.expires_ms > :now_ms)
LEFT JOIN grants AS g ON g.home_id = m.home_id AND g.user_id = m.user_id
  AND g.channel_id = c.id
LEFT JOIN observations AS o ON o.home_id = h.id AND o.channel_id = c.id
WHERE h.id = :home
  AND (h.owner_id = :uid OR m.role IN ('admin','member')
       OR (m.role = 'guest' AND g.access IS NOT NULL))
ORDER BY c.name, c.id;";

/// Return channels visible to `user_id` within `home_id` at `now_ms`.
///
/// Matches the permission query in `docs/db.md` so expiry takes effect without
/// waiting for background cleanup and missing observations return `None`.
pub fn list_authorized_channels(
    conn: &Connection,
    home_id: &HomeId,
    user_id: &UserId,
    now_ms: i64,
) -> Result<Vec<AuthorizedChannel>, StorageError> {
    let mut stmt = conn.prepare(AUTHORIZED_CHANNELS_SQL)?;
    let rows = stmt.query_map(
        named_params! {
            ":home": home_id.as_str(),
            ":uid": user_id.as_str(),
            ":now_ms": now_ms,
        },
        |row| {
            let id_raw: String = row.get(0)?;
            let name_raw: String = row.get(1)?;
            let room_id: Option<String> = row.get(2)?;
            let value_json: Option<String> = row.get(3)?;
            let observed_ms: Option<i64> = row.get(4)?;
            let revision: Option<i64> = row.get(5)?;
            let may_control: i64 = row.get(6)?;
            Ok((
                id_raw,
                name_raw,
                room_id,
                value_json,
                observed_ms,
                revision,
                may_control == 1,
            ))
        },
    )?;

    let mut out = Vec::new();
    for row in rows {
        let (id_raw, name_raw, room_id, value_json, observed_ms, revision, may_control) = row?;
        let id = ChannelId::new(id_raw).map_err(|err| StorageError::Invariant {
            message: format!("invalid stored channel_id: {err}"),
        })?;
        let name = DisplayName::new(name_raw).map_err(|err| StorageError::Invariant {
            message: format!("invalid stored channel name: {err}"),
        })?;
        out.push(AuthorizedChannel {
            id,
            name,
            room_id,
            value_json,
            observed_ms,
            revision,
            may_control,
        });
    }
    Ok(out)
}
