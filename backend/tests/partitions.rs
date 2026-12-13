//! Partition coverage for the RANGE-partitioned `audit_logs` and `downloads`
//! tables.
//!
//! Each test gets its own freshly created database (dropped afterwards), so
//! results do not depend on what earlier runs left behind. Dates handed to
//! the maintenance routine are fixed, never "now", except where the test is
//! specifically about the real current date.

use axum::http::StatusCode;
use axum_test::TestServer;
use chrono::{Months, NaiveDate, Utc};
use diesel::pg::PgConnection;
use diesel::{Connection, RunQueryDsl, sql_query};
use helm_hub_backend::{
    AppState, app,
    config::Config,
    db::{init_pool, run_migrations},
    services::partitions::{MaintenanceOutcome, ensure_partitions},
};
use metrics_exporter_prometheus::PrometheusBuilder;
use serde_json::json;
use std::net::SocketAddr;
use uuid::Uuid;

/// A throwaway database on the server `DATABASE_URL` points at.
struct FreshDb {
    admin_url: String,
    name: String,
    url: String,
}

impl FreshDb {
    fn create() -> Self {
        dotenvy::dotenv().ok();
        let base = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
        let (server, _db) = base.rsplit_once('/').expect("DATABASE_URL needs a db name");
        let name = format!("helmhub_test_{}", Uuid::new_v4().simple());
        let admin_url = format!("{server}/postgres");
        let url = format!("{server}/{name}");

        let mut admin = PgConnection::establish(&admin_url).expect("connect to postgres db");
        sql_query(format!("CREATE DATABASE {name}"))
            .execute(&mut admin)
            .expect("create test database");

        run_migrations(&url);
        Self {
            admin_url,
            name,
            url,
        }
    }

    fn conn(&self) -> PgConnection {
        PgConnection::establish(&self.url).expect("connect to test database")
    }
}

impl Drop for FreshDb {
    fn drop(&mut self) {
        if let Ok(mut admin) = PgConnection::establish(&self.admin_url) {
            let _ = sql_query(format!(
                "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                self.name
            ))
            .execute(&mut admin);
        }
    }
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

/// Inserts one row into each partitioned table at `at` (an SQL timestamptz
/// expression). `downloads` has a foreign key to `artifact_versions`; the
/// FK trigger is switched off for this transaction because only partition
/// routing is under test here, and routing is not trigger-based.
fn insert_both_at(conn: &mut PgConnection, at: &str) -> Result<(), diesel::result::Error> {
    conn.transaction(|c| {
        sql_query(format!(
            "INSERT INTO audit_logs (action, target_type, created_at) VALUES ('test', 'test', {at})"
        ))
        .execute(c)?;
        sql_query("SET LOCAL session_replication_role = replica").execute(c)?;
        sql_query(format!(
            "INSERT INTO downloads (artifact_version_id, created_at) VALUES (uuid_generate_v4(), {at})"
        ))
        .execute(c)?;
        Ok(())
    })
}

#[derive(diesel::QueryableByName)]
struct Count {
    #[diesel(sql_type = diesel::sql_types::BigInt)]
    n: i64,
}

fn partition_count(conn: &mut PgConnection) -> i64 {
    sql_query(
        "SELECT count(*) AS n FROM pg_inherits \
         WHERE inhparent IN ('audit_logs'::regclass, 'downloads'::regclass)",
    )
    .get_result::<Count>(conn)
    .unwrap()
    .n
}

#[tokio::test]
async fn migrations_alone_cover_today_and_two_months_ahead() {
    let db = FreshDb::create();
    let mut conn = db.conn();

    insert_both_at(&mut conn, "now()").expect("insert dated today");
    insert_both_at(&mut conn, "now() + interval '2 months'").expect("insert dated +2 months");
    insert_both_at(&mut conn, "TIMESTAMPTZ '2026-05-15 12:00:00+00'")
        .expect("the original May 2026 partition is still there");
}

#[tokio::test]
async fn maintenance_creates_current_and_upcoming_months() {
    let db = FreshDb::create();
    let pool = init_pool(&db.url, 2);
    let mut conn = db.conn();

    // Far beyond anything the migration created.
    assert!(
        insert_both_at(&mut conn, "TIMESTAMPTZ '2031-07-10 12:00:00+00'").is_err(),
        "precondition: no partition for 2031-07 yet"
    );

    let mut aconn = pool.get().await.unwrap();
    let outcome = ensure_partitions(&mut aconn, date(2031, 7, 10), 2)
        .await
        .expect("maintenance runs");
    // 2031-07, -08, -09 for two tables.
    assert_eq!(outcome, MaintenanceOutcome::Ran { created: 6 });

    insert_both_at(&mut conn, "TIMESTAMPTZ '2031-07-10 12:00:00+00'").expect("today");
    insert_both_at(&mut conn, "TIMESTAMPTZ '2031-09-30 23:59:59+00'").expect("+2 months");
}

#[tokio::test]
async fn second_run_is_a_noop() {
    let db = FreshDb::create();
    let pool = init_pool(&db.url, 2);
    let mut conn = db.conn();
    let mut aconn = pool.get().await.unwrap();

    let first = ensure_partitions(&mut aconn, date(2032, 1, 1), 3)
        .await
        .unwrap();
    assert_eq!(first, MaintenanceOutcome::Ran { created: 8 });
    let after_first = partition_count(&mut conn);

    let second = ensure_partitions(&mut aconn, date(2032, 1, 31), 3)
        .await
        .unwrap();
    assert_eq!(second, MaintenanceOutcome::Ran { created: 0 });
    assert_eq!(partition_count(&mut conn), after_first);
}

#[tokio::test]
async fn concurrent_runs_do_not_error() {
    let db = FreshDb::create();
    let pool = init_pool(&db.url, 8);

    let runs = (0..6).map(|_| {
        let pool = pool.clone();
        tokio::spawn(async move {
            let mut c = pool.get().await.unwrap();
            ensure_partitions(&mut c, date(2033, 3, 3), 2).await
        })
    });
    let results = futures_util::future::join_all(runs).await;

    let mut created = 0;
    for r in results {
        match r.expect("task did not panic").expect("run did not error") {
            MaintenanceOutcome::Ran { created: n } => created += n,
            MaintenanceOutcome::Skipped => {}
        }
    }
    // Each month/table pair is created exactly once, by whichever run won.
    assert_eq!(created, 6);

    let mut conn = db.conn();
    insert_both_at(&mut conn, "TIMESTAMPTZ '2033-05-20 00:00:00+00'").expect("covered");
}

#[tokio::test]
async fn tolerates_a_differently_named_partition_for_the_same_month() {
    let db = FreshDb::create();
    let pool = init_pool(&db.url, 2);
    let mut conn = db.conn();
    sql_query(
        "CREATE TABLE audit_logs_handmade PARTITION OF audit_logs \
         FOR VALUES FROM ('2034-01-01') TO ('2034-02-01')",
    )
    .execute(&mut conn)
    .unwrap();

    let mut aconn = pool.get().await.unwrap();
    let outcome = ensure_partitions(&mut aconn, date(2034, 1, 5), 0)
        .await
        .expect("an overlapping partition is skipped, not an error");
    // Only downloads_y2034m01 is new.
    assert_eq!(outcome, MaintenanceOutcome::Ran { created: 1 });
}

#[tokio::test]
async fn register_succeeds_on_a_fresh_database() {
    let db = FreshDb::create();
    let mut config = Config::from_env();
    config.database_url = db.url.clone();

    let state = AppState {
        db: init_pool(&db.url, 2),
        config,
        metrics: PrometheusBuilder::new().build_recorder().handle(),
        http_client: reqwest::Client::new(),
    };
    let server = TestServer::new(app(state).into_make_service_with_connect_info::<SocketAddr>());

    let username = format!("fresh-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let response = server
        .post("/api/auth/register")
        .json(&json!({
            "username": username,
            "email": format!("{username}@example.com"),
            "password": "password123",
        }))
        .await;
    response.assert_status(StatusCode::OK);

    // The register audit row landed in this month's partition.
    let mut conn = db.conn();
    let n = sql_query("SELECT count(*) AS n FROM audit_logs WHERE action = 'register'")
        .get_result::<Count>(&mut conn)
        .unwrap()
        .n;
    assert_eq!(n, 1, "on {}", Utc::now().date_naive());
}

#[test]
fn months_helper_is_sane() {
    // Guards the arithmetic the maintenance window relies on.
    assert_eq!(
        date(2026, 12, 13).checked_add_months(Months::new(2)),
        Some(date(2027, 2, 13))
    );
}
