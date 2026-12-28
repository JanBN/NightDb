//! Headless end-to-end run of the whole window. Screenshots are written to
//! `target/ui-shots` when `NIGHTDB_SHOTS` is set.
use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;

use crate::NightDbApp;
use crate::state::{SessionKey, SessionStatus, WorkspaceTab};

static UI_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

type App = Harness<'static, Option<NightDbApp>>;

fn harness() -> App {
    let dir = std::env::temp_dir().join(format!("nightdb-ui-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // SAFETY: set before the app spawns any thread; there is a single UI test.
    unsafe { std::env::set_var("NIGHTDB_CONFIG_DIR", &dir) };
    Harness::builder()
        .with_size(egui::vec2(1440.0, 900.0))
        .wgpu()
        .build_ui_state(
            |ui, app: &mut Option<NightDbApp>| match app {
                Some(app) => app.frame(ui),
                // Fonts installed now are usable from the next frame.
                None => *app = Some(NightDbApp::new(ui.ctx())),
            },
            None,
        )
}

fn app(h: &mut App) -> &mut NightDbApp {
    h.state_mut().as_mut().expect("app started")
}

/// Run frames until `done`, giving background queries time to answer.
fn wait(h: &mut App, what: &str, mut done: impl FnMut(&mut NightDbApp) -> bool) {
    let start = Instant::now();
    loop {
        h.step();
        if h.state().is_some() && done(app(h)) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
    for _ in 0..4 {
        h.step();
    }
}

fn shot(h: &mut App, name: &str) {
    if std::env::var_os("NIGHTDB_SHOTS").is_none() {
        return;
    }
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/ui-shots");
    std::fs::create_dir_all(dir).unwrap();
    h.render()
        .expect("render")
        .save(format!("{dir}/{name}.png"))
        .unwrap();
}

fn button(h: &mut App, pos: Pos2, pressed: bool) {
    h.event(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
}

fn click(h: &mut App, pos: Pos2) {
    h.event(Event::PointerMoved(pos));
    h.step();
    button(h, pos, true);
    h.step();
    button(h, pos, false);
    for _ in 0..3 {
        h.step();
    }
}

fn drag(h: &mut App, from: Pos2, to: Pos2) {
    h.event(Event::PointerMoved(from));
    h.step();
    button(h, from, true);
    h.step();
    for i in 1..=8 {
        let t = i as f32 / 8.0;
        h.event(Event::PointerMoved(from + (to - from) * t));
        h.step();
    }
    button(h, to, false);
    for _ in 0..3 {
        h.step();
    }
}

fn key(h: &mut App, key: Key, modifiers: Modifiers) {
    h.event(Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    });
    h.step();
}

fn table<'a>(h: &'a mut App) -> &'a mut crate::state::TableTab {
    let app = app(h);
    let id = app.active_tab.expect("a tab");
    app.table_mut(id).expect("a table tab")
}

fn loaded(app: &mut NightDbApp) -> bool {
    app.active_tab
        .and_then(|id| app.table_mut(id))
        .is_some_and(|t| t.loading.is_none())
}

#[test]
fn window_walkthrough() {
    let _guard = UI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = harness();
    wait(&mut h, "demo schema", |app| {
        app.sessions
            .values()
            .any(|s| matches!(s.status, SessionStatus::Ready))
    });
    shot(&mut h, "01-start");

    app(&mut h).show_table_panel = false;

    // Explorer search: enable Columns scope, find column, Enter opens the table at the match.
    h.get_by_label("Columns").click();
    h.step();
    app(&mut h).sidebar.focus_search = true;
    h.step();
    h.step();
    h.event(Event::Text("amount".into()));
    h.step();
    h.step();
    shot(&mut h, "s1-search-column");
    key(&mut h, Key::Enter, Modifiers::NONE);
    wait(&mut h, "column from search", loaded);
    assert_eq!(table(&mut h).table.name, "orders");
    let column = table(&mut h).columns.iter().position(|c| c.name == "amount").unwrap();
    assert!(table(&mut h).grid.is_picked(column));
    shot(&mut h, "s2-opened-column");
    for (name, text) in [
        ("s3-search-names", "cust"),
        ("s4-search-type", "type:int"),
        ("s5-search-nothing", "zzz"),
    ] {
        app(&mut h).sidebar.search = text.into();
        h.step();
        h.step();
        shot(&mut h, name);
    }
    app(&mut h).sidebar.search.clear();
    app(&mut h).tabs.clear();
    app(&mut h).active_tab = None;
    h.step();
    let (key_, events) = {
        let app = app(&mut h);
        let key_ = SessionKey {
            conn_id: app.connections[0].id.clone(),
            database: String::new(),
        };
        let events = app.sessions[&key_]
            .schema
            .tables
            .iter()
            .find(|t| t.name == "events")
            .unwrap()
            .clone();
        (key_, events)
    };
    app(&mut h).open_table(&key_, events);
    wait(&mut h, "first page", loaded);
    assert_eq!(table(&mut h).rows.len(), 1000);
    shot(&mut h, "02-grid");

    // Scrolling to the end loads the next block of 1000.
    table(&mut h).grid.select(999, 0);
    h.step();
    wait(&mut h, "second page", |app| {
        app.active_tab
            .and_then(|id| app.table_mut(id))
            .is_some_and(|t| t.rows.len() >= 2000 && t.loading.is_none())
    });
    shot(&mut h, "03-lazy");

    // Clicking a header sorts: ascending, then descending.
    let header = pos2(795.0, 149.0);
    click(&mut h, header);
    wait(&mut h, "sort asc", loaded);
    assert_eq!(table(&mut h).sorts.len(), 1);
    assert!(table(&mut h).sql.contains("ORDER BY \"duration_ms\" ASC"), "{}", table(&mut h).sql);
    std::thread::sleep(Duration::from_millis(400));
    click(&mut h, header);
    wait(&mut h, "sort desc", loaded);
    assert!(table(&mut h).sql.contains("ORDER BY \"duration_ms\" DESC"));
    let t = table(&mut h);
    assert!(t.value(0, 4).as_f64().unwrap() >= t.value(1, 4).as_f64().unwrap());
    shot(&mut h, "04-sorted");

    // The filter menu opens next to the button that was clicked.
    click(&mut h, pos2(643.0, 179.0));
    shot(&mut h, "05-filter-menu");
    key(&mut h, Key::Escape, Modifiers::NONE);
    h.step();

    // Typing into a filter box and pressing Enter filters on the server.
    click(&mut h, pos2(589.0, 179.0));
    h.event(Event::Text("^log".into()));
    h.step();
    key(&mut h, Key::Enter, Modifiers::NONE);
    wait(&mut h, "filtered", loaded);
    assert_eq!(table(&mut h).applied_filters.get("kind").map(String::as_str), Some("^log"));
    assert!(table(&mut h).total.unwrap() < 50_000);
    shot(&mut h, "06-filtered");

    // Dragging a header moves the column.
    drag(&mut h, pos2(581.0, 149.0), pos2(374.0, 149.0));
    assert_eq!(table(&mut h).grid.ordered()[0], 2);
    shot(&mut h, "07-reordered");

    // Editing is staged and previewed as SQL before anything is written.
    table(&mut h).set_value(0, 3, nightdb_core::model::CellValue::Int(9));
    crate::table_view::delete_rows(table(&mut h), vec![2]);
    h.step();
    shot(&mut h, "08-pending");
    key(&mut h, Key::S, Modifiers::COMMAND);
    h.step();
    assert!(app(&mut h).review.is_some());
    shot(&mut h, "09-review");
    app(&mut h).review = None;
    table(&mut h).discard_changes();

    table(&mut h).view = crate::state::TableView::Structure;
    h.step();
    h.step();
    shot(&mut h, "10-structure");

    app(&mut h).inspector.open = true;
    table(&mut h).view = crate::state::TableView::Data;
    table(&mut h).grid.select(0, 5);
    h.step();
    h.step();
    shot(&mut h, "11-inspector");
    app(&mut h).inspector.open = false;

    app(&mut h).open_query(
        &key_,
        None,
        "-- revenue per customer\nSELECT c.name, COUNT(*) AS orders, SUM(o.amount) AS revenue\nFROM orders o\nJOIN customers c ON c.id = o.customer_id\nGROUP BY c.name\nORDER BY revenue DESC;\nSELECT 42 AS answer;".into(),
    );
    h.step();
    key(&mut h, Key::Enter, Modifiers::COMMAND);
    wait(&mut h, "query", |app| {
        matches!(app.active_tab.and_then(|id| app.query_mut(id)), Some(q) if q.running.is_none() && !q.messages.is_empty())
    });
    shot(&mut h, "12-query");

    assert!(app(&mut h).history.entries.len() == 1);

    // Completion offers the columns of an aliased table.
    app(&mut h).open_query(&key_, None, String::new());
    h.step();
    let id = app(&mut h).active_tab.unwrap();
    let editor = egui::Id::unique(("sql", id));
    h.ctx.memory_mut(|m| m.request_focus(editor));
    h.step();
    for c in "select * from customers c where c.".chars() {
        h.event(Event::Text(c.to_string()));
        h.step();
    }
    h.step();
    shot(&mut h, "16-completion");
    key(&mut h, Key::Tab, Modifiers::NONE);
    h.step();
    let sql = app(&mut h).query_mut(id).unwrap().sql.clone();
    assert!(sql.len() > "select * from customers c where c.".len(), "{sql}");

    // Commit writes to the database and reloads.
    let customers = app(&mut h).sessions[&key_]
        .schema
        .tables
        .iter()
        .find(|t| t.name == "customers")
        .unwrap()
        .clone();
    app(&mut h).open_table(&key_, customers);
    wait(&mut h, "customers", loaded);
    table(&mut h).set_value(0, 1, nightdb_core::model::CellValue::Text("Alica Nová".into()));
    let id = app(&mut h).active_tab.unwrap();
    app(&mut h).review_changes(id);
    let review = app(&mut h).review.take().expect("review");
    app(&mut h).commit(review);
    wait(&mut h, "commit", |app| {
        app.active_tab
            .and_then(|id| app.table_mut(id))
            .is_some_and(|t| !t.committing && t.loading.is_none())
    });
    assert!(!table(&mut h).has_changes());
    assert_eq!(table(&mut h).error, None);
    assert_eq!(table(&mut h).value(0, 1).as_display_string(), "Alica Nová");

    // Failed commit keeps the review dialog open and shows the error inside it.
    crate::table_view::add_row(table(&mut h), None);
    table(&mut h).set_value(0, 1, nightdb_core::model::CellValue::Text("NoCountry".into()));
    app(&mut h).review_changes(id);
    assert!(app(&mut h).review.is_some());
    app(&mut h).commit_review();
    wait(&mut h, "failed commit", |app| {
        app.review.as_ref().is_some_and(|r| !r.committing && r.error.is_some())
    });
    assert!(app(&mut h).review.as_ref().unwrap().error.as_ref().unwrap().contains("Nothing was saved"));
    assert_eq!(table(&mut h).error, None);
    app(&mut h).review = None;
    table(&mut h).discard_changes();

    // Ctrl+Del stages row deletion and review shows DELETE SQL.
    click(&mut h, pos2(386.0, 211.0));
    key(&mut h, Key::Delete, Modifiers::COMMAND);
    h.step();
    assert!(table(&mut h).deleted.contains(&0));
    app(&mut h).review_changes(id);
    assert!(app(&mut h).review.as_ref().unwrap().sql.contains("DELETE FROM"));
    let review = app(&mut h).review.as_mut().unwrap();
    assert!(!review.references.is_empty() && !review.cascade);
    review.cascade = true;
    review.rebuild();
    assert!(review.sql.contains("WHERE EXISTS"), "{}", review.sql);
    h.step();
    h.step();
    shot(&mut h, "17-cascade-review");
    app(&mut h).review = None;
    table(&mut h).discard_changes();

    // Master-detail: orders of the selected customer.
    let link = crate::table_view::Relations::of(
        &table(&mut h).table.clone(),
        &app(&mut h).sessions[&key_].schema.tables.clone(),
    )
    .links
    .into_iter()
    .map(|l| l.0)
    .find(|l| l.table == "orders")
    .expect("dependent table");
    app(&mut h).open_detail(id, link);
    wait(&mut h, "detail", |app| {
        app.table_mut(id)
            .and_then(|t| t.detail.as_ref())
            .is_some_and(|d| d.loading.is_none())
    });
    assert_eq!(table(&mut h).detail.as_ref().unwrap().rows.len(), 1);
    // Selecting another row refreshes the detail pane.
    table(&mut h).grid.select(1, 0);
    app(&mut h).sync_detail(id);
    wait(&mut h, "detail sync", |app| {
        app.table_mut(id)
            .and_then(|t| t.detail.as_ref())
            .is_some_and(|d| d.loading.is_none())
    });
    assert_eq!(
        table(&mut h).detail.as_ref().unwrap().value(0, 1).as_display_string(),
        "2"
    );
    shot(&mut h, "17-detail");
    // Several selected rows show the related rows of all of them.
    click(&mut h, pos2(386.0, 211.0));
    key(&mut h, Key::ArrowDown, Modifiers::SHIFT);
    wait(&mut h, "multi-row detail", |app| {
        app.table_mut(id)
            .and_then(|t| t.detail.as_ref())
            .is_some_and(|d| d.loading.is_none())
    });
    let detail = table(&mut h).detail.as_ref().unwrap();
    let mut owners: Vec<String> = (0..detail.rows.len())
        .map(|row| detail.value(row, 1).as_display_string())
        .collect();
    owners.sort();
    owners.dedup();
    assert_eq!(owners, ["1", "2"]);
    table(&mut h).detail = None;

    // Keyboard navigation and copy work on the grid.
    click(&mut h, pos2(386.0, 211.0));
    key(&mut h, Key::ArrowDown, Modifiers::NONE);
    key(&mut h, Key::ArrowRight, Modifiers::NONE);
    assert_eq!(table(&mut h).grid.selected_cell(), Some((1, 1)));
    h.event(Event::Copy);
    h.step();
    let copied = h.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    });
    assert_eq!(copied.as_deref(), Some("Bob Kovac"));

    table(&mut h).view = crate::state::TableView::Form;
    h.step();
    h.step();
    shot(&mut h, "18-form");
    table(&mut h).view = crate::state::TableView::Ddl;
    wait(&mut h, "ddl", |app| {
        app.active_tab
            .and_then(|id| app.table_mut(id))
            .is_some_and(|t| matches!(&t.ddl, Some(Ok(s)) if s.contains("CREATE TABLE")))
    });
    shot(&mut h, "19-ddl");
    table(&mut h).view = crate::state::TableView::Data;

    // Second sidebar: references open the detail, filters and columns live there.
    app(&mut h).show_table_panel = true;
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "20-panel");
    let id = app(&mut h).active_tab.unwrap();
    // The explorer also lists "orders"; the reference row is the one further right.
    let reference = h
        .get_all_by_label("orders")
        .map(|node| node.rect().center())
        .max_by(|a, b| a.x.total_cmp(&b.x))
        .expect("reference row");
    click(&mut h, reference);
    wait(&mut h, "detail from sidebar", |app| {
        app.table_mut(id)
            .and_then(|t| t.detail.as_ref())
            .is_some_and(|d| d.loading.is_none())
    });
    table(&mut h).filters.insert("country".into(), "=SK".into());
    app(&mut h).reload(id, false);
    wait(&mut h, "sidebar filter", loaded);
    assert_eq!(table(&mut h).rows.len(), 3);
    // The detail follows the first row of the filtered master.
    wait(&mut h, "detail after filter", |app| {
        app.table_mut(id)
            .and_then(|t| t.detail.as_ref())
            .is_some_and(|d| d.loading.is_none())
    });
    let detail = table(&mut h).detail.as_ref().unwrap();
    assert_eq!(detail.filters.get("customer_id").map(String::as_str), Some("=1"));
    shot(&mut h, "21-panel-detail");
    // Detail 1 also has its own sidebar (Columns / Filters / References) below Master's.
    let mut show_alls: Vec<_> = h.get_all_by_label("Show all").map(|n| n.rect().top()).collect();
    show_alls.sort_by(f32::total_cmp);
    assert_eq!(show_alls.len(), 2, "master and detail should each have a sidebar");
    assert!(show_alls[1] > show_alls[0], "detail sidebar should be below master");
    // Clicking a reference in Detail 1 opens Detail 2 underneath it.
    let detail_ref = h
        .get_all_by_label("customers")
        .map(|node| node.rect().center())
        .max_by(|a, b| a.y.total_cmp(&b.y))
        .expect("detail reference row");
    click(&mut h, detail_ref);
    wait(&mut h, "nested detail", |app| {
        app.table_mut(id)
            .and_then(|t| t.detail.as_ref())
            .and_then(|d| d.detail.as_ref())
            .is_some_and(|d2| d2.loading.is_none())
    });
    assert!(table(&mut h).detail.as_ref().unwrap().detail.is_some());
    // Closing Detail 1 cascades to Detail 2.
    let close_detail1 = h
        .get_all_by_label("Close detail")
        .map(|n| n.rect().center())
        .min_by(|a, b| a.y.total_cmp(&b.y))
        .expect("close detail 1");
    click(&mut h, close_detail1);
    h.step();
    assert!(table(&mut h).detail.is_none());
    table(&mut h).filters.clear();
    app(&mut h).reload(id, false);
    wait(&mut h, "filters cleared", loaded);
    // Columns list: Ctrl+click selects several, dragging moves them together.
    let ctrl = |h: &mut App, on: bool| {
        let modifiers = if on { Modifiers::COMMAND } else { Modifiers::NONE };
        h.event(Event::ModifiersChanged(modifiers));
    };
    let show_all_bottom = h.get_by_label("Show all").rect().bottom();
    let col_y = |idx: usize| show_all_bottom + 16.0 + (idx as f32) * 24.0;
    ctrl(&mut h, true);
    click(&mut h, pos2(371.0, col_y(1)));
    click(&mut h, pos2(371.0, col_y(2)));
    ctrl(&mut h, false);
    drag(&mut h, pos2(371.0, col_y(2)), pos2(371.0, col_y(7) + 8.0));
    assert_eq!(table(&mut h).grid.ordered(), [0, 3, 4, 5, 6, 7, 1, 2]);
    shot(&mut h, "22-columns-moved");
    // The checkbox of a selected column hides the whole selection.
    click(&mut h, pos2(338.0, col_y(6)));
    assert_eq!(table(&mut h).grid.visible(), [0, 3, 4, 5, 6, 7]);
    let all = h.get_by_label("Show all").rect().center();
    click(&mut h, all);

    // Grid header: Ctrl+click, then Shift+click for a range, then drag the block.
    ctrl(&mut h, true);
    click(&mut h, pos2(710.0, 149.0));
    ctrl(&mut h, false);
    h.event(Event::ModifiersChanged(Modifiers::SHIFT));
    click(&mut h, pos2(900.0, 149.0));
    ctrl(&mut h, false);
    shot(&mut h, "23-header-selected");
    drag(&mut h, pos2(800.0, 149.0), pos2(600.0, 149.0));
    assert_eq!(table(&mut h).grid.ordered(), [3, 4, 5, 0, 6, 7, 1, 2]);
    assert!(table(&mut h).sorts.is_empty(), "selecting must not sort");
    shot(&mut h, "24-header-moved");

    app(&mut h).show_table_panel = false;
    h.step();

    app(&mut h).quick_open = Some(Default::default());
    h.step();
    h.step();
    shot(&mut h, "13-quick-open");
    // A column typed into the palette opens its table at that column.
    h.event(Event::Text("orders.amount".into()));
    h.step();
    h.step();
    shot(&mut h, "s6-quick-open-column");
    key(&mut h, Key::Enter, Modifiers::NONE);
    wait(&mut h, "column from palette", loaded);
    assert!(app(&mut h).quick_open.is_none());
    assert_eq!(table(&mut h).table.name, "orders");
    let column = table(&mut h).columns.iter().position(|c| c.name == "amount").unwrap();
    assert!(table(&mut h).grid.is_picked(column));

    app(&mut h).form = Some(crate::dialogs::ConnectionForm::new_connection());
    h.step();
    h.step();
    shot(&mut h, "14-connection");
    app(&mut h).form = None;

    app(&mut h).settings.theme_mode = crate::theme::ThemeMode::Light;
    let ctx = app(&mut h).ctx.clone();
    app(&mut h).apply_theme(&ctx);
    app(&mut h).active_tab = app(&mut h).tabs.first().map(WorkspaceTab::id);
    for _ in 0..4 {
        h.step();
    }
    app(&mut h).show_table_panel = true;
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "15-light");

    // Collapsing the bottom Objects section maximizes Connections and anchors the title at the bottom.
    assert!(app(&mut h).sidebar.objects_open);
    let objects_hdr = h
        .get_all_by_label("TABLES, VIEWS, FUNCTIONS")
        .next()
        .unwrap()
        .rect();
    click(&mut h, objects_hdr.center());
    h.step();
    assert!(!app(&mut h).sidebar.objects_open);
    let collapsed_rect = h
        .get_all_by_label("TABLES, VIEWS, FUNCTIONS")
        .next()
        .unwrap()
        .rect();
    assert!(collapsed_rect.top() > objects_hdr.top(), "collapsed header should move down");
    click(&mut h, collapsed_rect.center());
    h.step();
    assert!(app(&mut h).sidebar.objects_open);

    // Collapsing Connections also works and leaves Objects expanded.
    let conns_hdr = h.get_all_by_label("CONNECTIONS").next().unwrap().rect();
    click(&mut h, conns_hdr.center());
    h.step();
    assert!(!app(&mut h).sidebar.connections_open);
    click(&mut h, conns_hdr.center());
    h.step();
    assert!(app(&mut h).sidebar.connections_open);
}

#[test]
fn query_designer_splitter_resizes() {
    let _guard = UI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = harness();
    wait(&mut h, "demo schema", |app| {
        app.sessions
            .values()
            .any(|s| matches!(s.status, SessionStatus::Ready))
    });
    app(&mut h).new_query_designer();
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "qd-01-open");

    let (before_ratio, cols_rect) = {
        let cols_rect = h
            .get_all_by_label("Columns")
            .max_by_key(|n| n.rect().left() as i32)
            .unwrap()
            .rect();
        let tab = app(&mut h)
            .tabs
            .iter()
            .find_map(|t| match t {
                WorkspaceTab::QueryDesigner(d) => Some(d),
                _ => None,
            })
            .unwrap();
        (tab.split_ratio, cols_rect)
    };
    assert!(
        cols_rect.top() > 400.0,
        "bottom pane should start below the canvas (~54% height), got {cols_rect:?}"
    );

    // Drag just above the Columns tab bar (where the splitter is) downward.
    let drag_start = pos2(cols_rect.center().x, cols_rect.top() - 7.0);
    let drag_end = pos2(cols_rect.center().x, cols_rect.top() + 80.0);
    h.event(Event::PointerMoved(drag_start));
    h.step();
    button(&mut h, drag_start, true);
    h.step();
    h.event(Event::PointerMoved(drag_end));
    h.step();
    button(&mut h, drag_end, false);
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "qd-02-after-drag");

    let (after_ratio, after_cols_rect) = {
        let after_cols_rect = h
            .get_all_by_label("Columns")
            .max_by_key(|n| n.rect().left() as i32)
            .unwrap()
            .rect();
        let tab = app(&mut h)
            .tabs
            .iter()
            .find_map(|t| match t {
                WorkspaceTab::QueryDesigner(d) => Some(d),
                _ => None,
            })
            .unwrap();
        (tab.split_ratio, after_cols_rect)
    };
    assert!(
        after_ratio > before_ratio + 0.05,
        "splitter drag down should increase split_ratio: before={before_ratio}, after={after_ratio}"
    );
    assert!(
        after_cols_rect.top() > cols_rect.top() + 40.0,
        "bottom pane should move down after drag: before={cols_rect:?}, after={after_cols_rect:?}"
    );
}

#[test]
fn restores_open_db_and_tabs_across_restart() {
    let _guard = UI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("nightdb-restore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // SAFETY: protected by UI_TEST_LOCK; isolated test directory.
    unsafe { std::env::set_var("NIGHTDB_CONFIG_DIR", &dir) };

    let (key, first_col) = {
        let mut h = Harness::builder()
            .with_size(egui::vec2(1440.0, 900.0))
            .with_accessibility_check(false)
            .wgpu()
            .build_ui_state(
                |ui, app: &mut Option<NightDbApp>| match app {
                    Some(app) => app.frame(ui),
                    None => *app = Some(NightDbApp::new(ui.ctx())),
                },
                None,
            );

        wait(&mut h, "initial session ready", |a| {
            a.sessions
                .values()
                .any(|s| matches!(s.status, SessionStatus::Ready))
        });

        let (key, table, first_col) = {
            let a = app(&mut h);
            let key = a.sessions.keys().next().unwrap().clone();
            let table = a.sessions[&key].schema.tables[0].clone();
            let first_col = table.columns[0].name.clone();
            (key, table, first_col)
        };

        {
            let a = app(&mut h);
            let tid = a.open_table(&key, table).unwrap();
            if let Some(t) = a.table_mut(tid) {
                t.pinned = true;
                t.filters.insert(first_col.clone(), "NOT NULL".to_string());
                t.sorts.push(nightdb_core::model::SortSpec {
                    column: first_col.clone(),
                    dir: nightdb_core::model::SortDir::Desc,
                });
            }
            a.open_query(
                &key,
                Some("Saved Query".to_string()),
                "SELECT 42;".to_string(),
            );
            a.open_er_diagram(&key);
            // Make the query tab (index 1) active before closing.
            let qid = a.tabs[1].id();
            a.activate(qid);
            a.show_sql_log = true;
        }
        h.step();
        // Dropping `h` drops `NightDbApp` and saves workspace.json.
        (key, first_col)
    };

    // Reopen app in the exact same config directory.
    let mut h2 = Harness::builder()
        .with_size(egui::vec2(1440.0, 900.0))
        .with_accessibility_check(false)
        .wgpu()
        .build_ui_state(
            |ui, app: &mut Option<NightDbApp>| match app {
                Some(app) => app.frame(ui),
                None => *app = Some(NightDbApp::new(ui.ctx())),
            },
            None,
        );

    wait(&mut h2, "restored session ready and table loaded", |a| {
        a.sessions
            .get(&key)
            .is_some_and(|s| matches!(s.status, SessionStatus::Ready))
            && a.tabs.first().is_some_and(|t| match t {
                WorkspaceTab::Table(tbl) => tbl.loading.is_none() && !tbl.rows.is_empty(),
                _ => false,
            })
    });

    let a = app(&mut h2);
    assert_eq!(a.sidebar.selected_source.as_ref(), Some(&key));
    assert!(a.show_sql_log);
    assert_eq!(a.tabs.len(), 3);
    assert_eq!(a.active_tab, Some(a.tabs[1].id()));

    match &a.tabs[0] {
        WorkspaceTab::Table(t) => {
            assert!(t.pinned);
            assert_eq!(t.filters.get(&first_col).map(String::as_str), Some("NOT NULL"));
            assert_eq!(t.sorts.len(), 1);
            assert_eq!(t.sorts[0].dir, nightdb_core::model::SortDir::Desc);
        }
        _ => panic!("expected first tab to be Table"),
    }
    match &a.tabs[1] {
        WorkspaceTab::Query(q) => {
            assert_eq!(q.title, "Saved Query");
            assert_eq!(q.sql, "SELECT 42;");
        }
        _ => panic!("expected second tab to be Query"),
    }
    assert!(matches!(a.tabs[2], WorkspaceTab::ErDiagram(_)));

    drop(h2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preview_tabs_replace_and_promote_on_change() {
    let _guard = UI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("nightdb-preview-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // SAFETY: protected by UI_TEST_LOCK; isolated test directory.
    unsafe { std::env::set_var("NIGHTDB_CONFIG_DIR", &dir) };

    let mut h = Harness::builder()
        .with_size(egui::vec2(1280.0, 800.0))
        .with_accessibility_check(false)
        .wgpu()
        .build_ui_state(
            |ui, app: &mut Option<NightDbApp>| match app {
                Some(app) => app.frame(ui),
                None => *app = Some(NightDbApp::new(ui.ctx())),
            },
            None,
        );

    wait(&mut h, "initial session ready", |a| {
        a.sessions
            .values()
            .any(|s| matches!(s.status, SessionStatus::Ready) && s.schema.tables.len() >= 2)
    });

    let key = app(&mut h).sessions.keys().next().unwrap().clone();
    let tables = app(&mut h).sessions[&key].schema.tables.clone();
    let t1 = tables[0].clone();
    let t2 = tables[1].clone();

    // Opening first table creates a preview tab and stays preview after loading.
    let tid1 = app(&mut h).open_table(&key, t1.clone()).unwrap();
    wait(&mut h, "t1 loaded", loaded);
    h.step();
    h.step();
    assert_eq!(app(&mut h).tabs.len(), 1);
    assert!(app(&mut h).tabs[0].preview());

    // Opening second table replaces the preview tab and stays preview after loading.
    let tid2 = app(&mut h).open_table(&key, t2.clone()).unwrap();
    wait(&mut h, "t2 loaded", loaded);
    h.step();
    h.step();
    assert_ne!(tid1, tid2);
    assert_eq!(app(&mut h).tabs.len(), 1);
    assert_eq!(app(&mut h).tabs[0].id(), tid2);
    assert!(app(&mut h).tabs[0].preview());

    // Promoting (e.g., double-click permanent open) keeps it open.
    app(&mut h).open_table_view_with_mode(
        &key,
        t2,
        crate::state::TableView::Data,
        None,
        false,
        false,
    );
    assert!(!app(&mut h).tabs[0].preview());

    // Opening first table again now opens a second tab in preview mode.
    let tid1_again = app(&mut h).open_table(&key, t1).unwrap();
    assert_eq!(app(&mut h).tabs.len(), 2);
    assert_eq!(app(&mut h).tabs[1].id(), tid1_again);
    assert!(app(&mut h).tabs[1].preview());

    // Opening an empty query replaces the preview tab, and typing SQL promotes it.
    app(&mut h).open_query(&key, None, String::new());
    assert_eq!(app(&mut h).tabs.len(), 2);
    assert!(app(&mut h).tabs[1].preview());
    let qid = app(&mut h).tabs[1].id();
    let editor = egui::Id::unique(("sql", qid));
    h.ctx.memory_mut(|m| m.request_focus(editor));
    h.step();
    h.event(Event::Text("SELECT 1;".into()));
    h.step();
    assert!(!app(&mut h).tabs[1].preview());

    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore]
fn generate_readme_screenshot() {
    let _guard = UI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = harness();
    wait(&mut h, "demo schema", |app| {
        app.sessions
            .values()
            .any(|s| matches!(s.status, SessionStatus::Ready))
    });

    let (key_, customers, events) = {
        let app = app(&mut h);
        let key_ = SessionKey {
            conn_id: app.connections[0].id.clone(),
            database: String::new(),
        };
        let tables = &app.sessions[&key_].schema.tables;
        let customers = tables.iter().find(|t| t.name == "customers").unwrap().clone();
        let events = tables.iter().find(|t| t.name == "events").unwrap().clone();
        (key_, customers, events)
    };

    app(&mut h).open_table(&key_, customers);
    wait(&mut h, "customers loaded", loaded);
    if let Some(tab) = app(&mut h).tabs.first_mut() {
        tab.set_preview(false);
    }

    app(&mut h).open_query(
        &key_,
        Some("revenue_by_country.sql".into()),
        "SELECT country, COUNT(*) AS customers, SUM(mrr) AS total_mrr\nFROM customers\nGROUP BY country\nORDER BY total_mrr DESC;".into(),
    );
    if let Some(tab) = app(&mut h).tabs.last_mut() {
        tab.set_preview(false);
    }

    app(&mut h).open_table(&key_, events);
    wait(&mut h, "events loaded", loaded);
    table(&mut h).grid.select(2, 3);
    app(&mut h).inspector.open = true;
    h.step();
    h.step();

    // Render Light half
    app(&mut h).settings.theme_mode = crate::theme::ThemeMode::Light;
    {
        let settings = app(&mut h).settings.clone();
        crate::settings::apply_current_theme(&h.ctx, &settings);
    }
    for _ in 0..4 {
        h.step();
    }
    let light = h.render().expect("render light");

    // Render Dark half
    app(&mut h).settings.theme_mode = crate::theme::ThemeMode::Dark;
    {
        let settings = app(&mut h).settings.clone();
        crate::settings::apply_current_theme(&h.ctx, &settings);
    }
    for _ in 0..4 {
        h.step();
    }
    let dark = h.render().expect("render dark");

    assert_eq!(light.dimensions(), dark.dimensions());
    let (w, h_px) = light.dimensions();
    let split_x = w / 2;
    let mut combined = light.clone();
    for y in 0..h_px {
        for x in split_x..w {
            combined.put_pixel(x, y, *dark.get_pixel(x, y));
        }
    }

    let docs_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs");
    std::fs::create_dir_all(docs_dir).unwrap();
    combined.save(format!("{docs_dir}/screenshot.png")).unwrap();
}

#[test]
fn duplicate_tab_copies_query_and_inserts_next_to_original() {
    let _guard = UI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = harness();
    wait(&mut h, "demo schema", |app| {
        app.sessions
            .values()
            .any(|s| matches!(s.status, SessionStatus::Ready))
    });

    let orig_id = {
        let a = app(&mut h);
        let key = a.current_key().expect("active demo key");
        a.open_query(&key, Some("My Query".into()), "SELECT 42;".into());
        let id = a.active_tab.expect("query tab active");
        if let Some(tab) = a.tabs.iter_mut().find(|t| t.id() == id) {
            tab.set_color(crate::theme::TabColor::Blue);
            tab.set_preview(true);
        }
        id
    };
    h.step();

    let (orig_idx, dup_id) = {
        let a = app(&mut h);
        let orig_idx = a.tabs.iter().position(|t| t.id() == orig_id).unwrap();
        let before_len = a.tabs.len();
        a.duplicate_tab(orig_id);
        assert_eq!(a.tabs.len(), before_len + 1);
        let dup_id = a.active_tab.expect("duplicated tab should be active");
        assert_ne!(dup_id, orig_id);
        (orig_idx, dup_id)
    };
    h.step();

    let a = app(&mut h);
    assert_eq!(a.tabs[orig_idx + 1].id(), dup_id);
    assert!(!a.tabs[orig_idx + 1].pinned());
    assert!(!a.tabs[orig_idx + 1].preview());
    assert_eq!(a.tabs[orig_idx + 1].color(), crate::theme::TabColor::Blue);
    match &a.tabs[orig_idx + 1] {
        WorkspaceTab::Query(q) => {
            assert_eq!(q.title, "My Query");
            assert_eq!(q.sql, "SELECT 42;");
        }
        _ => panic!("expected duplicated tab to be Query"),
    }
}

#[test]
fn split_pane_renders_two_tables_side_by_side_and_merges() {
    let _guard = UI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = harness();
    wait(&mut h, "demo schema", |app| {
        app.sessions
            .values()
            .any(|s| matches!(s.status, SessionStatus::Ready))
    });

    let (t1_id, t2_id) = {
        let a = app(&mut h);
        let key = a.current_key().expect("active demo key");
        let tables = a.sessions.get(&key).unwrap().schema.tables.clone();
        assert!(tables.len() >= 2, "demo db needs at least 2 tables");
        let id1 = a.open_table(&key, tables[0].clone()).unwrap();
        a.promote_tab(id1);
        let id2 = a.open_table(&key, tables[1].clone()).unwrap();
        a.promote_tab(id2);
        (id1, id2)
    };
    h.step();

    // Move second table to Right split and render several frames side-by-side.
    {
        let a = app(&mut h);
        a.tab_manager.move_tab_to_group(
            &mut a.tabs,
            &mut a.active_tab,
            t2_id,
            crate::tabs::TabGroupSide::Right,
            None,
        );
        assert!(a.tab_manager.split_open);
        assert_eq!(a.tab_manager.focused_group, crate::tabs::TabGroupSide::Right);
        assert_eq!(a.active_tab, Some(t2_id));
        assert_eq!(a.tab_manager.secondary_active_tab, Some(t1_id));
    }
    h.step();
    h.step();

    // Split Right (duplicate) into a 3rd tab and merge back to single pane.
    {
        let a = app(&mut h);
        a.split_tab_right(t1_id);
        assert!(a.tab_manager.split_open);
        a.tab_manager.merge_split(&a.tabs, &mut a.active_tab);
        assert!(!a.tab_manager.split_open);
        assert_eq!(a.tab_manager.focused_group, crate::tabs::TabGroupSide::Left);
    }
    h.step();
}

#[test]
fn ctrl_and_shift_click_select_several_tables() {
    let _guard = UI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = harness();
    wait(&mut h, "demo schema", |app| {
        app.sessions
            .values()
            .any(|s| matches!(s.status, SessionStatus::Ready))
    });
    let names: Vec<String> = app(&mut h)
        .sessions
        .values()
        .find(|s| matches!(s.status, SessionStatus::Ready))
        .unwrap()
        .schema
        .tables
        .iter()
        .filter(|t| !t.is_view)
        .map(|t| t.display_name())
        .collect();
    assert!(names.len() >= 3, "{names:?}");
    let pos: Vec<Pos2> = names[..3]
        .iter()
        .map(|n| h.get_all_by_label(n).next().unwrap().rect().center())
        .collect();
    let selected = |h: &mut App| {
        let mut s: Vec<String> = app(h)
            .sidebar
            .selected_tables
            .iter()
            .map(|(_, n)| n.clone())
            .collect();
        s.sort();
        s
    };
    let sorted = |ix: &[usize]| {
        let mut s: Vec<String> = ix.iter().map(|&i| names[i].clone()).collect();
        s.sort();
        s
    };

    click(&mut h, pos[0]);
    h.event(Event::ModifiersChanged(Modifiers::SHIFT));
    click(&mut h, pos[2]);
    assert_eq!(selected(&mut h), sorted(&[0, 1, 2]));

    h.event(Event::ModifiersChanged(Modifiers::COMMAND));
    click(&mut h, pos[1]);
    assert_eq!(selected(&mut h), sorted(&[0, 2]));
}

#[test]
fn related_column_from_foreign_key() {
    let _guard = UI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = harness();
    wait(&mut h, "demo schema", |app| {
        app.sessions
            .values()
            .any(|s| matches!(s.status, SessionStatus::Ready))
    });
    app(&mut h).show_table_panel = true;
    let (key_, orders) = {
        let app = app(&mut h);
        let key_ = SessionKey {
            conn_id: app.connections[0].id.clone(),
            database: String::new(),
        };
        let orders = app.sessions[&key_]
            .schema
            .tables
            .iter()
            .find(|t| t.name == "orders")
            .unwrap()
            .clone();
        (key_, orders)
    };
    app(&mut h).open_table(&key_, orders);
    wait(&mut h, "orders", loaded);
    h.step();

    h.get_by_label("Expand customer_id").click();
    h.step();
    h.step();
    let row = h.get_by_label("customer_id.name").rect();
    // Checkbox sits just left of the column name.
    click(&mut h, pos2(row.left() + 36.0, row.center().y));
    wait(&mut h, "related column", |app| {
        app.active_tab
            .and_then(|id| app.table_mut(id))
            .is_some_and(|t| {
                t.loading.is_none()
                    && t.columns.iter().any(|c| c.name == "customer_id.name")
                    && t.rows.iter().any(|r| r.iter().any(|v| v.as_display_string() == "Alice Novak"))
            })
    });

    table(&mut h)
        .filters
        .insert("customer_id.name".into(), "Alice".into());
    let id = app(&mut h).active_tab.unwrap();
    app(&mut h).reload(id, false);
    wait(&mut h, "related filter", loaded);
    assert_eq!(table(&mut h).rows.len(), 1);
    let name_col = table(&mut h)
        .columns
        .iter()
        .position(|c| c.name == "customer_id.name")
        .unwrap();
    assert_eq!(table(&mut h).rows[0][name_col].as_display_string(), "Alice Novak");

    table(&mut h).filters.clear();
    table(&mut h).sorts = vec![nightdb_core::model::SortSpec {
        column: "customer_id.name".into(),
        dir: nightdb_core::model::SortDir::Desc,
    }];
    app(&mut h).reload(id, false);
    wait(&mut h, "related sort", loaded);
    assert_eq!(
        table(&mut h).rows[0][name_col].as_display_string(),
        "Erik Szabo"
    );
}
