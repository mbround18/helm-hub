//! Keeps monthly partitions of `audit_logs` and `downloads` ahead of time.
//!
//! Both tables are `PARTITION BY RANGE (created_at)` with one partition per
//! month (`<table>_yYYYYmMM`) and deliberately no DEFAULT partition, so an
//! insert dated in a month without a partition fails. The work is done by the
//! SQL function `ensure_time_partitions` (migration
//! `2026-12-13-0000_ensure_monthly_partitions`), which is idempotent and
//! takes a transaction-scoped advisory lock so concurrent replicas are safe:
//! a replica that loses the race skips instead of waiting or failing.

use chrono::{Datelike, Months, NaiveDate, Utc};
use diesel::sql_query;
use diesel::sql_types::{Date, Integer};
use diesel_async::{AsyncPgConnection, RunQueryDsl};
use opentelemetry::{KeyValue, global};
use std::time::Duration;

use crate::db::DbPool;

/// Months beyond the current one that must always have a partition.
pub const MONTHS_AHEAD: u32 = 3;
/// How often the background task re-checks.
pub const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

pub const METRIC_RUNS_TOTAL: &str = "helm_hub_partition_maintenance_runs_total";
pub const METRIC_CREATED_TOTAL: &str = "helm_hub_partitions_created_total";
pub const METRIC_LAST_SUCCESS: &str =
    "helm_hub_partition_maintenance_last_success_timestamp_seconds";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaintenanceOutcome {
    /// This replica held the lock; `created` partitions were new.
    Ran { created: i32 },
    /// Another session held the lock and is doing the work.
    Skipped,
}

#[derive(diesel::QueryableByName)]
struct Created {
    #[diesel(sql_type = Integer)]
    created: i32,
}

/// Ensures partitions exist from the month of `today` through `months_ahead`
/// months after it, for both tables.
pub async fn ensure_partitions(
    conn: &mut AsyncPgConnection,
    today: NaiveDate,
    months_ahead: u32,
) -> Result<MaintenanceOutcome, diesel::result::Error> {
    let from = today.with_day(1).expect("day 1 exists in every month");
    let through = from
        .checked_add_months(Months::new(months_ahead))
        .expect("partition window within chrono's range");

    let row: Created = sql_query("SELECT public.ensure_time_partitions($1, $2) AS created")
        .bind::<Date, _>(from)
        .bind::<Date, _>(through)
        .get_result(conn)
        .await?;

    Ok(match row.created {
        -1 => MaintenanceOutcome::Skipped,
        n => MaintenanceOutcome::Ran { created: n },
    })
}

/// One maintenance pass with logging and metrics. Never fails the caller:
/// a failure is logged and retried on the next pass (the window is
/// [`MONTHS_AHEAD`] months, so there is plenty of slack).
pub async fn run_once(pool: &DbPool) {
    let meter = global::meter("helm-hub-backend");
    let otel_runs = meter.u64_counter(METRIC_RUNS_TOTAL).build();

    let outcome = match pool.get().await {
        Ok(mut conn) => ensure_partitions(&mut conn, Utc::now().date_naive(), MONTHS_AHEAD)
            .await
            .map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };

    let label = match &outcome {
        Ok(MaintenanceOutcome::Ran { created }) => {
            tracing::info!(
                created,
                months_ahead = MONTHS_AHEAD,
                "Partition maintenance ran"
            );
            metrics::counter!(METRIC_CREATED_TOTAL).increment(*created as u64);
            meter
                .u64_counter(METRIC_CREATED_TOTAL)
                .build()
                .add(*created as u64, &[]);
            let now = Utc::now().timestamp() as f64;
            metrics::gauge!(METRIC_LAST_SUCCESS).set(now);
            meter
                .f64_gauge(METRIC_LAST_SUCCESS)
                .build()
                .record(now, &[]);
            "ok"
        }
        Ok(MaintenanceOutcome::Skipped) => {
            tracing::info!("Partition maintenance skipped: another replica holds the lock");
            "skipped"
        }
        Err(e) => {
            tracing::error!(error = %e, "Partition maintenance failed; will retry");
            "error"
        }
    };
    metrics::counter!(METRIC_RUNS_TOTAL, "outcome" => label).increment(1);
    otel_runs.add(1, &[KeyValue::new("outcome", label)]);
}

/// Re-runs maintenance every [`MAINTENANCE_INTERVAL`]. The startup pass is
/// done separately by the caller, so the first tick is one interval out.
pub async fn start_background_maintenance(pool: DbPool) {
    let start = tokio::time::Instant::now() + MAINTENANCE_INTERVAL;
    let mut interval = tokio::time::interval_at(start, MAINTENANCE_INTERVAL);
    loop {
        interval.tick().await;
        run_once(&pool).await;
    }
}
