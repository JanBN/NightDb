//! End to end test against a real SQL Server. Skipped unless `NIGHTDB_MSSQL_HOST` is set.
//!
//! It creates and drops its own database, so the login needs `CREATE DATABASE`.
//! `NIGHTDB_MSSQL_HOST` takes `server`, `server\instance` or a `\\.\pipe\...` path;
//! without `NIGHTDB_MSSQL_USER` it signs in with Windows authentication.
//!
//! ```powershell
//! sqllocaldb create NightDBTest -s
//! $env:NIGHTDB_MSSQL_HOST = (sqllocaldb info NightDBTest | Select-String 'np:(.*)').Matches[0].Groups[1].Value
//! cargo test -p nightdb-drivers --test mssql
//! ```
use std::sync::Arc;
use std::time::{Duration, Instant};

use nightdb_core::changes::RowChange;
use nightdb_core::driver::DbDriver;
use nightdb_core::model::{
    CellValue, ConnectionConfig, DbKind, RoutineKind, SortDir, SortSpec, TableInfo, TableQuery,
};
use nightdb_drivers::create_driver;

fn config(database: &str) -> Option<ConnectionConfig> {
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    let host = var("NIGHTDB_MSSQL_HOST");
    (!host.is_empty()).then(|| ConnectionConfig {
        kind: DbKind::Mssql,
        host,
        port: var("NIGHTDB_MSSQL_PORT").parse().unwrap_or(1433),
        username: var("NIGHTDB_MSSQL_USER"),
        password: var("NIGHTDB_MSSQL_PASSWORD"),
        database: database.to_string(),
        ..Default::default()
    })
}

const FIXTURE: &str = r#"
CREATE SCHEMA sales
GO
CREATE TABLE sales.[cust]]omer] (
    code varchar(10) NOT NULL CONSTRAINT PK_customer PRIMARY KEY,
    name nvarchar(100) NOT NULL
)
GO
CREATE TABLE dbo.items (
    id int IDENTITY(1,1) CONSTRAINT PK_items PRIMARY KEY,
    customer varchar(10) NULL CONSTRAINT FK_items_customer
        REFERENCES sales.[cust]]omer] (code) ON DELETE SET NULL,
    name nvarchar(max) NULL,
    qty smallint NOT NULL CONSTRAINT DF_items_qty DEFAULT (1) CONSTRAINT CK_items_qty CHECK (qty >= 0),
    price money NULL,
    ratio decimal(38,10) NULL,
    weight real NULL,
    score float NULL,
    active bit NULL,
    born date NULL,
    at datetime NULL,
    at2 datetime2(7) NULL,
    zoned datetimeoffset(3) NULL,
    daytime time(7) NULL,
    small smalldatetime NULL,
    uid uniqueidentifier NULL,
    raw varbinary(max) NULL,
    doc xml NULL,
    old_text ntext NULL,
    path hierarchyid NULL,
    place geography NULL,
    anything sql_variant NULL,
    version rowversion,
    doubled AS (qty * 2) PERSISTED,
    tiny tinyint NULL
)
GO
CREATE INDEX IX_items_name ON dbo.items (customer DESC) INCLUDE (qty) WHERE qty > 0
GO
INSERT INTO sales.[cust]]omer] VALUES ('A', N'Žofia'), ('B', N'O''Brien [x]_%')
GO
INSERT INTO dbo.items (customer, name, qty, price, ratio, weight, score, active, born, at, at2, zoned,
                       daytime, small, uid, raw, doc, old_text, path, place, anything, tiny)
VALUES ('A', N'first', 5, 922337203685477.5807, -1234567890123456789012345678.0000000001, 0.1, 2.5, 1,
        '2025-06-15', '2025-06-15T10:20:30.007', '2025-06-15T10:20:30.1234567', '2025-06-15T10:20:30.5+02:00',
        '23:59:59.9999999', '2025-06-15T10:20:00', '6F9619FF-8B86-D011-B42D-00C04FC964FF', 0x00FF,
        N'<a/>', N'legacy', '/1/2/', geography::Point(48, 17, 4326), CAST(42 AS sql_variant), 255),
       (NULL, N'second [x]', 0, 1.5, 2, NULL, NULL, 0,
        '2024-01-01', '2024-01-01', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, CAST(N'text' AS sql_variant), NULL)
GO
CREATE VIEW dbo.v_items AS SELECT id, name, price FROM dbo.items
GO
CREATE PROCEDURE dbo.p_items @min int AS
BEGIN
    SELECT id FROM dbo.items WHERE qty >= @min;
    SELECT 2;
END
GO
CREATE FUNCTION dbo.f_one() RETURNS int AS BEGIN RETURN 1; END
GO
CREATE TRIGGER dbo.tr_items ON dbo.items AFTER UPDATE AS
    UPDATE sales.[cust]]omer] SET name = name;
"#;

fn query_of(table: &TableInfo) -> TableQuery {
    TableQuery {
        schema: table.schema.clone(),
        table: table.name.clone(),
        columns: table.columns.clone(),
        key_columns: table.key_columns(),
        limit: 100,
        ..Default::default()
    }
}

async fn exercise(driver: Arc<dyn DbDriver>) {
    driver.execute_script(FIXTURE, 1000).await.expect("fixture");

    let schema = driver.list_schema().await.expect("schema");
    let table = |name: &str| {
        schema
            .tables
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("table {name}"))
            .clone()
    };
    let items = table("items");
    assert!(table("v_items").is_view);
    assert_eq!(table("cust]omer").schema.as_deref(), Some("sales"));
    assert_eq!(items.key_columns(), ["id"]);
    assert_eq!(items.foreign_keys[0].to_table, "cust]omer");
    assert_eq!(items.indexes.len(), 2);
    let kinds: Vec<(&str, RoutineKind)> = schema
        .routines
        .iter()
        .map(|r| (r.name.as_str(), r.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("f_one", RoutineKind::Function),
            ("p_items", RoutineKind::Procedure),
            ("tr_items", RoutineKind::Trigger),
        ]
    );
    assert!(schema.routines[1].definition.contains("SELECT 2"));

    // Every type reads back as written.
    let mut query = query_of(&items);
    let page = driver.fetch_table(&query).await.expect("page");
    assert_eq!(page.rows.len(), 2);
    let value = |column: &str, row: usize| {
        let i = page.columns.iter().position(|c| c.name == column).unwrap();
        page.rows[row][i].as_display_string()
    };
    for (column, expected) in [
        ("id", "1"),
        ("qty", "5"),
        ("price", "922337203685477.5807"),
        ("ratio", "-1234567890123456789012345678.0000000001"),
        ("weight", "0.1"),
        ("score", "2.5"),
        ("active", "true"),
        ("born", "2025-06-15"),
        ("at", "2025-06-15 10:20:30.007"),
        ("at2", "2025-06-15 10:20:30.1234567"),
        ("zoned", "2025-06-15 10:20:30.5 +02:00"),
        ("daytime", "23:59:59.9999999"),
        ("small", "2025-06-15 10:20:00"),
        ("uid", "6F9619FF-8B86-D011-B42D-00C04FC964FF"),
        ("raw", "<2 bytes>"),
        ("doc", "<a/>"),
        ("old_text", "legacy"),
        ("path", "/1/2/"),
        ("place", "POINT (17 48)"),
        ("anything", "42"),
        ("doubled", "10"),
        ("tiny", "255"),
    ] {
        assert_eq!(value(column, 0), expected, "{column}");
    }
    assert_eq!(value("name", 1), "second [x]");

    // Filter syntax, by column type.
    for (column, filter, rows) in [
        ("name", "^fir", 1),
        ("name", "$ond", 0),
        ("name", "[x]", 1),
        ("name", "=first, =nothing", 1),
        ("name", "=7", 0),
        ("name", "TRUE", 0),
        ("qty", ">0 <10", 1),
        ("qty", "=0", 1),
        ("qty", "1.5", 0),
        ("price", "=1.5", 1),
        ("price", "<=2", 1),
        ("active", "TRUE", 1),
        ("born", "2025", 1),
        ("born", ">=2025-01-01", 1),
        ("at", "2025-06-15", 1),
        ("at", "2025-06-15 10:20", 1),
        ("at", "<2025", 1),
        ("at", "~2024", 1),
        ("at2", "2025-06", 1),
        ("zoned", "2025", 1),
        ("daytime", "^23", 1),
        ("uid", "6f96", 1),
        ("anything", "42", 1),
        ("old_text", "EMPTY", 1),
        ("customer", "NOT NULL", 1),
    ] {
        query.filters = vec![(column.to_string(), filter.to_string())];
        let found = driver
            .fetch_table(&query)
            .await
            .unwrap_or_else(|e| panic!("{column} {filter}: {e}"));
        assert_eq!(found.rows.len(), rows, "{column} {filter}");
        assert_eq!(driver.count_table(&query).await.unwrap(), rows as u64);
    }
    query.filters.clear();
    for (search, rows) in [("second", 1), ("legacy", 1), ("TRUE", 1), ("2025", 1)] {
        query.search_text = Some(search.to_string());
        let found = driver
            .fetch_table(&query)
            .await
            .unwrap_or_else(|e| panic!("search {search}: {e}"));
        assert_eq!(found.rows.len(), rows, "search {search}");
    }
    query.search_text = None;

    // Sorting by any column, including the ones SQL Server cannot order directly, and paging.
    for column in &items.columns {
        query.sorts = vec![SortSpec {
            column: column.name.clone(),
            dir: SortDir::Desc,
        }];
        driver
            .fetch_table(&query)
            .await
            .unwrap_or_else(|e| panic!("sort {}: {e}", column.name));
    }
    query.sorts = vec![SortSpec {
        column: "price".to_string(),
        dir: SortDir::Asc,
    }];
    query.limit = 1;
    query.offset = 1;
    let second = driver.fetch_table(&query).await.unwrap();
    assert_eq!(second.rows.len(), 1);
    assert_eq!(second.rows[0][0], CellValue::Int(1));

    // Scripts: GO batches, repeat count, temporary tables across batches, row counts.
    let results = driver
        .execute_script(
            "CREATE TABLE #t (a int)\nGO\nINSERT INTO #t VALUES (1), (2)\nGO 3\nSELECT * FROM #t; SELECT 'x' AS y\nGO\nUPDATE #t SET a = a\nGO\nEXEC dbo.p_items 1",
            4,
        )
        .await
        .expect("script");
    let affected: Vec<_> = results.iter().map(|r| r.affected_rows).collect();
    assert_eq!(
        affected,
        [None, Some(2), Some(2), Some(2), None, None, Some(6), None, None]
    );
    assert_eq!(results[4].rows.len(), 4);
    assert!(results[4].truncated);
    assert_eq!(results[5].columns[0].name, "y");
    assert_eq!(results[7].rows.len(), 1);
    let error = driver
        .execute_script("SELECT 1\nGO\n\nSELECT *\nFROM missing", 10)
        .await
        .expect_err("missing table");
    assert!(error.to_string().starts_with("Line 4:"), "{error}");

    // Staged changes, through a trigger, in one transaction.
    query.sorts.clear();
    query.offset = 0;
    query.limit = 100;
    let id = |i: i64| vec![("id".to_string(), CellValue::Int(i))];
    let set = |column: &str, value: CellValue| (column.to_string(), value);
    let text = |s: &str| CellValue::Text(s.to_string());
    let changed = driver
        .apply_changes(
            Some("dbo"),
            "items",
            &[
                RowChange::Update {
                    key: id(1),
                    set: vec![
                        set("name", text("Ľubo's")),
                        set("price", text("12.3456")),
                        set("ratio", text("3.25")),
                        set("active", CellValue::Bool(false)),
                        set("at", text("2025-12-31 23:59:59.997")),
                        set("at2", text("2025-12-31 23:59:59.9999999")),
                        set("zoned", text("2025-12-31 23:00:00 -05:00")),
                        set("raw", CellValue::Null),
                        set("uid", CellValue::Null),
                        set("path", text("/3/")),
                    ],
                },
                RowChange::Insert {
                    values: vec![set("qty", CellValue::Int(7)), set("name", text("third"))],
                },
                RowChange::Delete { key: id(2) },
            ],
        )
        .await
        .expect("apply");
    assert_eq!(changed, 3);
    let page = driver.fetch_table(&query).await.unwrap();
    let value = |column: &str| {
        let i = page.columns.iter().position(|c| c.name == column).unwrap();
        page.rows[0][i].as_display_string()
    };
    assert_eq!(value("name"), "Ľubo's");
    assert_eq!(value("price"), "12.3456");
    assert_eq!(value("at"), "2025-12-31 23:59:59.997");
    assert_eq!(value("zoned"), "2025-12-31 23:00:00 -05:00");
    assert_eq!(value("raw"), "NULL");

    driver
        .apply_changes(
            Some("sales"),
            "cust]omer",
            &[RowChange::Update {
                key: vec![set("code", text("A"))],
                set: vec![set("name", text("Ján"))],
            }],
        )
        .await
        .expect("varchar key");
    let failed = driver
        .apply_changes(
            Some("dbo"),
            "items",
            &[
                RowChange::Delete { key: id(1) },
                RowChange::Delete { key: id(999) },
            ],
        )
        .await;
    assert!(failed.is_err());
    assert_eq!(driver.count_table(&query).await.unwrap(), 2, "rolled back");

    // The DDL of a table runs again after dropping it.
    let ddl = driver.table_ddl(&items).await.expect("ddl");
    driver
        .execute_script(&format!("DROP VIEW dbo.v_items\nDROP TABLE dbo.items\n{ddl}"), 10)
        .await
        .unwrap_or_else(|e| panic!("{e}\n{ddl}"));
    let view = driver
        .table_ddl(&table("cust]omer"))
        .await
        .expect("ddl of a referenced table");
    assert!(view.contains("PRIMARY KEY CLUSTERED ([code])"), "{view}");

    // Cancel stops a running query.
    let running = driver.clone();
    let started = Instant::now();
    let task = tokio::spawn(async move {
        running.execute_script("WAITFOR DELAY '00:00:30'", 10).await
    });
    tokio::time::sleep(Duration::from_millis(1500)).await;
    driver.cancel().await;
    let cancelled = task.await.unwrap();
    assert!(cancelled.is_err());
    assert!(started.elapsed() < Duration::from_secs(10));
    driver.list_schema().await.expect("usable after cancel");
}

#[tokio::test(flavor = "multi_thread")]
async fn sql_server_end_to_end() {
    let Some(server) = config("master") else {
        eprintln!("skipped: NIGHTDB_MSSQL_HOST is not set");
        return;
    };
    let database = format!("nightdb_test_{}", std::process::id());
    let master = create_driver(&server).unwrap();
    master
        .execute_script(&format!("CREATE DATABASE {database}"), 10)
        .await
        .expect("create test database");
    assert!(master.list_databases().await.unwrap().contains(&database));

    let driver = create_driver(&config(&database).unwrap()).unwrap();
    // Run separately so that the database is dropped even when an assertion fails.
    let outcome = tokio::spawn(exercise(driver)).await;

    master
        .execute_script(
            &format!(
                "ALTER DATABASE {database} SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE {database}"
            ),
            10,
        )
        .await
        .expect("drop test database");
    outcome.expect("test");
}
