//! Incremental history retention. Never discard a pending request.

use crate::StorageError;
use rusqlite::Connection;

const DAY_MS: i64 = 86_400_000;

/// Remove at most 512 expired rows per table per pass, plus their dependent targets.
pub fn prune_history(conn: &mut Connection, now_ms: i64) -> Result<(), StorageError> {
    let tx = conn.transaction()?;
    let cutoff = now_ms.saturating_sub(DAY_MS);
    tx.execute(
        "DELETE FROM commands WHERE rowid IN (
            SELECT rowid FROM commands WHERE finished_ms < ?1 AND status <> 'pending'
            ORDER BY finished_ms LIMIT 512
        )",
        [cutoff],
    )?;
    tx.execute(
        "DELETE FROM command_requests WHERE rowid IN (
            SELECT rowid FROM command_requests WHERE finished_ms < ?1
            ORDER BY finished_ms LIMIT 512
        )",
        [cutoff],
    )?;
    tx.execute(
        "DELETE FROM audit_events WHERE seq IN (
            SELECT seq FROM audit_events WHERE created_ms < ?1 ORDER BY created_ms LIMIT 512
        )",
        [now_ms.saturating_sub(30 * DAY_MS)],
    )?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MIGRATIONS, apply_migrations, configure_connection};

    #[test]
    fn old_terminal_requests_expire_with_targets_but_pending_and_recent_survive() {
        let mut db = Connection::open_in_memory().expect("memory database");
        configure_connection(&db, false).expect("configure");
        apply_migrations(&db, &MIGRATIONS).expect("migrate");
        db.execute_batch(
            "INSERT INTO users VALUES ('u','Owner','local','owner');
             INSERT INTO homes (id,name,timezone,owner_id) VALUES ('h','House','UTC','u');
             INSERT INTO devices (home_id,id,vendor_id,name) VALUES ('h','d','v','device');
             INSERT INTO channels (home_id,id,device_id,name,kind) VALUES ('h','c','d','switch','switch');
             INSERT INTO command_requests VALUES ('h','u','old','{}',0,1), ('h','u','pending','{}',0,NULL),
                ('h','u','recent','{}',0,3000000000);
             INSERT INTO command_request_targets SELECT home_id,actor_id,request_id,'c',0,NULL FROM command_requests;
             INSERT INTO commands (home_id,actor_id,request_id,channel_id,desired_json,status,created_ms,finished_ms)
                SELECT home_id,actor_id,request_id,'c','true',iif(finished_ms IS NULL,'pending','confirmed'),0,finished_ms FROM command_requests;
             INSERT INTO audit_events (home_id,action,outcome,created_ms) VALUES ('h','test','ok',0),('h','test','ok',3000000000);"
        ).expect("seed history");
        prune_history(&mut db, 3_000_000_001).expect("prune");
        for table in ["commands", "command_requests", "command_request_targets"] {
            let (total, old): (i64, i64) = db
                .query_row(
                    &format!("SELECT count(*), sum(request_id = 'old') FROM {table}"),
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .expect("history");
            assert_eq!((total, old), (2, 0));
        }
        assert_eq!(
            db.query_row("SELECT count(*) FROM audit_events", [], |r| r
                .get::<_, i64>(0))
                .expect("count"),
            1
        );
    }
}
