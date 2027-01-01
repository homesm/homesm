//! What writing the last values costs the database thread.

use rusqlite::StatementStatus;

use super::*;
use crate::api::tests::home;

/// One statement stores every value's last reading: prepared once, run
/// for each.
#[tokio::test]
async fn the_last_values_are_written_by_one_statement() {
    let h = home().await;
    let runs = h
        .core
        .db
        .call(|dbs| {
            let rows = (1..=300)
                .map(|id| (id, Some("21.5".to_owned()), "fresh", 1_000, 1_000, None))
                .collect();
            write_last(dbs, rows)?;
            let st = dbs.state.prepare_cached(LAST_SQL).map_err(|e| e.to_string())?;
            Ok(st.get_status(StatementStatus::Run))
        })
        .await
        .unwrap();
    assert_eq!(runs, 300);
}
