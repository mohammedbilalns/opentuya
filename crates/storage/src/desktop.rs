//! Desktop favourites (permission-filtered on read) and user preferences.

use crate::error::StorageError;
use crate::queries::AuthorizedChannel;
use rusqlite::{Connection, OptionalExtension, named_params, params};
use tuya_domain::{ChannelId, DisplayName, HomeId, UserId};

/// Persisted theme choice for the desktop client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, StorageError> {
        match raw {
            "system" => Ok(Self::System),
            "light" => Ok(Self::Light),
            "dark" => Ok(Self::Dark),
            other => Err(StorageError::Invariant {
                message: format!("invalid theme preference {other:?}"),
            }),
        }
    }
}

/// Persisted per-user desktop UI preferences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserPreferences {
    pub user_id: UserId,
    pub theme: ThemeMode,
    pub high_contrast: bool,
    pub last_home_id: Option<HomeId>,
    pub updated_ms: u64,
}

/// Add or reorder a favourite channel for a user within a home.
pub fn set_favourite(
    conn: &Connection,
    home_id: &HomeId,
    user_id: &UserId,
    channel_id: &ChannelId,
    sort_order: i64,
) -> Result<(), StorageError> {
    conn.execute(
        "INSERT INTO favourites (home_id, user_id, channel_id, sort_order)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (home_id, user_id, channel_id) DO UPDATE SET
           sort_order = excluded.sort_order;",
        params![
            home_id.as_str(),
            user_id.as_str(),
            channel_id.as_str(),
            sort_order
        ],
    )?;
    Ok(())
}

/// Remove a favourite channel for a user.
pub fn remove_favourite(
    conn: &Connection,
    home_id: &HomeId,
    user_id: &UserId,
    channel_id: &ChannelId,
) -> Result<(), StorageError> {
    conn.execute(
        "DELETE FROM favourites WHERE home_id = ?1 AND user_id = ?2 AND channel_id = ?3;",
        params![home_id.as_str(), user_id.as_str(), channel_id.as_str()],
    )?;
    Ok(())
}

const AUTHORIZED_FAVOURITES_SQL: &str = "
SELECT c.id, c.name, c.room_id, o.value_json, o.observed_ms, o.revision,
       CASE WHEN h.owner_id = :uid OR m.role IN ('admin','member')
              OR (m.role = 'guest' AND g.access = 'control')
            THEN 1 ELSE 0 END AS may_control
FROM favourites AS f
JOIN homes AS h ON h.id = f.home_id
JOIN channels AS c ON c.home_id = f.home_id AND c.id = f.channel_id
LEFT JOIN members AS m ON m.home_id = h.id AND m.user_id = :uid
  AND (m.expires_ms IS NULL OR m.expires_ms > :now_ms)
LEFT JOIN grants AS g ON g.home_id = m.home_id AND g.user_id = m.user_id
  AND g.channel_id = c.id
LEFT JOIN observations AS o ON o.home_id = h.id AND o.channel_id = c.id
WHERE f.home_id = :home
  AND f.user_id = :uid
  AND (h.owner_id = :uid OR m.role IN ('admin','member')
       OR (m.role = 'guest' AND g.access IS NOT NULL))
ORDER BY f.sort_order, c.name, c.id;";

/// Return a user's favourites filtered by current permissions and expiry.
pub fn list_authorized_favourites(
    conn: &Connection,
    home_id: &HomeId,
    user_id: &UserId,
    now_ms: i64,
) -> Result<Vec<AuthorizedChannel>, StorageError> {
    let mut stmt = conn.prepare(AUTHORIZED_FAVOURITES_SQL)?;
    let rows = stmt.query_map(
        named_params! {
            ":home": home_id.as_str(),
            ":uid": user_id.as_str(),
            ":now_ms": now_ms,
        },
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, i64>(6)? == 1,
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

/// Save per-user desktop preferences.
pub fn save_user_preferences(
    conn: &Connection,
    prefs: &UserPreferences,
) -> Result<(), StorageError> {
    let updated = i64::try_from(prefs.updated_ms).unwrap_or(i64::MAX);
    conn.execute(
        "INSERT INTO user_preferences (user_id, theme, high_contrast, last_home_id, updated_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (user_id) DO UPDATE SET
           theme = excluded.theme,
           high_contrast = excluded.high_contrast,
           last_home_id = excluded.last_home_id,
           updated_ms = excluded.updated_ms;",
        params![
            prefs.user_id.as_str(),
            prefs.theme.as_str(),
            i64::from(prefs.high_contrast),
            prefs.last_home_id.as_ref().map(HomeId::as_str),
            updated,
        ],
    )?;
    Ok(())
}

/// Read per-user desktop preferences if saved.
pub fn get_user_preferences(
    conn: &Connection,
    user_id: &UserId,
) -> Result<Option<UserPreferences>, StorageError> {
    let row: Option<(String, i64, Option<String>, i64)> = conn
        .query_row(
            "SELECT theme, high_contrast, last_home_id, updated_ms
             FROM user_preferences
             WHERE user_id = ?1;",
            params![user_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((theme_raw, high_contrast, last_home_raw, updated_ms)) = row else {
        return Ok(None);
    };
    let last_home_id =
        last_home_raw
            .map(HomeId::new)
            .transpose()
            .map_err(|err| StorageError::Invariant {
                message: format!("invalid stored last_home_id: {err}"),
            })?;
    Ok(Some(UserPreferences {
        user_id: user_id.clone(),
        theme: ThemeMode::parse(&theme_raw)?,
        high_contrast: high_contrast == 1,
        last_home_id,
        updated_ms: u64::try_from(updated_ms).unwrap_or(0),
    }))
}
