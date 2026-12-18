use actix_web::{
    App,
    cookie::Cookie,
    http::{Method, StatusCode, header::LOCATION},
    test, web,
};

use crate::{
    configure, db,
    state::{AppState, Config},
};

fn new_state() -> web::Data<AppState> {
    let conn = db::open_in_memory().expect("in-memory database");
    let config = Config {
        cookie_secure: false,
        trust_proxy: false,
        ice_servers: Vec::new(),
    };
    web::Data::new(AppState::new(conn, &config))
}

struct Reply {
    status: StatusCode,
    body: String,
    location: Option<String>,
    session: Option<Cookie<'static>>,
}

/// Sends a request like the browser does: POSTs carry a form body.
macro_rules! send {
    ($app:expr, $method:expr, $uri:expr, $cookie:expr) => {
        send!($app, $method, $uri, $cookie, &[] as &[(&str, &str)])
    };
    ($app:expr, $method:expr, $uri:expr, $cookie:expr, $form:expr) => {{
        let mut req = test::TestRequest::default()
            .method($method)
            .uri($uri)
            .peer_addr("127.0.0.1:4000".parse().unwrap());
        let cookie: Option<&Cookie<'static>> = $cookie;
        if let Some(c) = cookie {
            req = req.cookie(c.clone());
        }
        if $method == Method::POST {
            req = req.set_form($form);
        }
        let resp = test::call_service(&$app, req.to_request()).await;
        let status = resp.status();
        let location = resp
            .headers()
            .get(LOCATION)
            .map(|v| v.to_str().unwrap().to_string());
        let session = resp
            .response()
            .cookies()
            .find(|c| c.name() == "sid" && !c.value().is_empty())
            .map(Cookie::into_owned);
        let body = String::from_utf8(test::read_body(resp).await.to_vec()).unwrap();
        Reply {
            status,
            body,
            location,
            session,
        }
    }};
}

macro_rules! app {
    ($state:expr) => {
        test::init_service(App::new().app_data($state.clone()).configure(configure)).await
    };
}

macro_rules! signup {
    ($app:expr, $name:expr, $invite:expr) => {{
        let r = send!(
            $app,
            Method::POST,
            "/signup",
            None,
            &[
                ("display_name", $name),
                ("username", $name),
                ("password", "correct horse"),
                ("invite", $invite),
            ]
        );
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
        (r.location.unwrap(), r.session.expect("session cookie"))
    }};
}

/// Creates an invite as the admin and returns its code.
macro_rules! invite {
    ($app:expr, $admin:expr) => {{
        let r = send!(
            $app,
            Method::POST,
            "/admin/invites",
            Some(&$admin),
            &[("note", "")]
        );
        assert_eq!(r.status, StatusCode::OK);
        let start = r.body.find("signup?invite=").unwrap() + "signup?invite=".len();
        r.body[start..]
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
    }};
}

#[actix_web::test]
async fn pages_and_assets_are_served() {
    let state = new_state();
    let app = app!(state);
    for uri in [
        "/up",
        "/board",
        "/signup",
        "/static/h.js",
        "/static/planner.js",
        "/static/beamer.js",
        "/static/app.css",
    ] {
        let r = send!(app, Method::GET, uri, None);
        assert_eq!(r.status, StatusCode::OK, "{uri}");
    }
    // Before anyone signed up, logging in leads to the setup page.
    let r = send!(app, Method::GET, "/login", None);
    assert_eq!(r.location.as_deref(), Some("/signup"));
    let r = send!(app, Method::GET, "/", None);
    assert_eq!(r.location.as_deref(), Some("/login"));
    let r = send!(app, Method::GET, "/static/../Cargo.toml", None);
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[actix_web::test]
async fn first_signup_is_admin_and_later_ones_need_an_invite() {
    let state = new_state();
    let app = app!(state);

    let (location, admin) = signup!(app, "alice", "");
    assert_eq!(location, "/admin");
    let r = send!(app, Method::GET, "/admin", Some(&admin));
    assert_eq!(r.status, StatusCode::OK);

    let r = send!(
        app,
        Method::POST,
        "/signup",
        None,
        &[
            ("display_name", "Bob"),
            ("username", "bob"),
            ("password", "correct horse")
        ]
    );
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    let code = invite!(app, admin);
    let (location, bob) = signup!(app, "bob", &code);
    assert_eq!(location, "/");

    // An invite works once.
    let r = send!(
        app,
        Method::POST,
        "/signup",
        None,
        &[
            ("display_name", "Eve"),
            ("username", "eve"),
            ("password", "correct horse"),
            ("invite", code.as_str())
        ]
    );
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Normal users cannot reach the admin view or its actions.
    let r = send!(app, Method::GET, "/admin", Some(&bob));
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = send!(app, Method::POST, "/admin/invites", Some(&bob));
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Usernames are case-insensitive; a wrong password is refused.
    let r = send!(
        app,
        Method::POST,
        "/login",
        None,
        &[("username", "BOB"), ("password", "correct horse")]
    );
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(r.session.is_some());
    let r = send!(
        app,
        Method::POST,
        "/login",
        None,
        &[("username", "bob"), ("password", "wrong password")]
    );
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(r.body.contains("Wrong username or password"));

    // After logging out the session no longer works.
    let r = send!(app, Method::POST, "/logout", Some(&bob));
    assert_eq!(r.location.as_deref(), Some("/login"));
    let r = send!(app, Method::GET, "/live/messages", Some(&bob));
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

/// POSTs JSON like the planner does.
macro_rules! send_json {
    ($app:expr, $uri:expr, $cookie:expr, $body:expr) => {{
        let req = test::TestRequest::post()
            .uri($uri)
            .peer_addr("127.0.0.1:4000".parse().unwrap())
            .cookie($cookie.clone())
            .set_json($body)
            .to_request();
        let resp = test::call_service(&$app, req).await;
        let status = resp.status();
        let body = String::from_utf8(test::read_body(resp).await.to_vec()).unwrap();
        (status, body)
    }};
}

fn seat(id: i64, x: i64, y: i64) -> serde_json::Value {
    serde_json::json!({ "id": id, "kind": "seat", "x": x, "y": y })
}

fn plan(width: i64, height: i64, items: &[serde_json::Value]) -> serde_json::Value {
    serde_json::json!({ "name": "Hall", "layout": { "width": width, "height": height, "items": items } })
}

#[actix_web::test]
async fn users_can_only_take_free_seats_and_free_their_own() {
    let state = new_state();
    let app = app!(state);
    let (_, admin) = signup!(app, "alice", "");
    let code = invite!(app, admin);
    let (_, bob) = signup!(app, "bob", &code);
    let code = invite!(app, admin);
    let (_, carol) = signup!(app, "carol", &code);

    // A new room opens in the planner.
    let r = send!(
        app,
        Method::POST,
        "/admin/rooms",
        Some(&admin),
        &[("name", "Hall"), ("template", "empty")]
    );
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(r.location.as_deref(), Some("/admin/rooms/1/plan"));
    let r = send!(app, Method::GET, "/admin/rooms/1/plan", Some(&admin));
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("data-plan="));
    assert!(r.body.contains("/static/planner.js"));
    let r = send!(app, Method::GET, "/admin/rooms/1/plan", Some(&bob));
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = send!(app, Method::GET, "/admin/rooms/1", Some(&admin));
    assert_eq!(r.location.as_deref(), Some("/admin/rooms/1/plan"));

    // Three seats and a table, which is not a seat.
    let table = serde_json::json!({ "id": 9, "kind": "table", "x": 0, "y": 2, "w": 2, "h": 1, "label": "Snacks" });
    let (status, body) = send_json!(
        app,
        "/admin/rooms/1/plan",
        admin,
        &plan(
            2,
            3,
            &[seat(1, 0, 0), seat(2, 1, 0), seat(3, 1, 1), table.clone()]
        )
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = send_json!(
        app,
        "/admin/rooms/1/plan",
        bob,
        &plan(2, 3, &[seat(1, 0, 0)])
    );
    assert_eq!(status, StatusCode::FORBIDDEN);

    let r = send!(app, Method::POST, "/seats/1/0/0/take", Some(&bob));
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Snacks"), "furniture is drawn on the plan");
    let r = send!(app, Method::POST, "/seats/1/0/0/take", Some(&carol));
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(r.body.contains("toast-item"), "errors are shown as a toast");
    let r = send!(app, Method::POST, "/seats/1/2/0/take", Some(&carol));
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "a table is not a seat");
    let r = send!(app, Method::POST, "/seats/1/1/0/take", Some(&carol));
    assert_eq!(
        r.status,
        StatusCode::BAD_REQUEST,
        "an empty cell is not a seat"
    );

    // Moving frees the old seat.
    let r = send!(app, Method::POST, "/seats/1/0/1/take", Some(&carol));
    assert_eq!(r.status, StatusCode::OK);
    let r = send!(app, Method::POST, "/seats/1/1/1/take", Some(&carol));
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("You sit at"));

    // Carol cannot remove Bob; leaving only frees her own seat.
    let r = send!(
        app,
        Method::POST,
        "/admin/rooms/1/seats/0/0/clear",
        Some(&carol)
    );
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = send!(app, Method::POST, "/seats/leave?room=1", Some(&carol));
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Pick a free seat"));
    assert!(r.body.contains("A1: bob"));

    // A seat that moves takes its occupant along, with its new label.
    let mut moved = seat(1, 0, 1);
    moved["label"] = serde_json::json!("VIP");
    let (status, body) = send_json!(
        app,
        "/admin/rooms/1/plan",
        admin,
        &plan(2, 3, &[moved, seat(2, 1, 0), seat(3, 1, 1), table.clone()])
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""evicted":0"#), "{body}");
    assert!(body.contains(r#"{"row":1,"col":0,"name":"bob"}"#), "{body}");
    let r = send!(app, Method::GET, "/", Some(&bob));
    assert!(r.body.contains("Hall / VIP"), "{}", r.body);

    // Plans that make no sense are refused.
    for (bad, why) in [
        (
            plan(2, 3, &[seat(1, 0, 0), seat(2, 0, 0)]),
            "two seats on one spot",
        ),
        (plan(2, 3, &[seat(1, 0, 0), seat(1, 1, 0)]), "duplicate id"),
        (plan(2, 3, &[seat(1, 2, 0)]), "outside the room"),
        (plan(0, 3, &[]), "no width"),
        (plan(41, 3, &[]), "too wide"),
        (
            plan(
                2,
                3,
                &[serde_json::json!({ "id": 1, "kind": "seat", "x": 0, "y": 0, "w": 2 })],
            ),
            "wide seat",
        ),
        (
            plan(
                2,
                3,
                &[serde_json::json!({ "id": 1, "kind": "sofa", "x": 0, "y": 0 })],
            ),
            "unknown kind",
        ),
    ] {
        let (status, body) = send_json!(app, "/admin/rooms/1/plan", admin, &bad);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {body}");
    }

    // The admin can clear a seat; the planner gets the new occupancy back.
    let r = send!(
        app,
        Method::POST,
        "/admin/rooms/1/seats/1/0/clear",
        Some(&admin)
    );
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains(r#""seats":[]"#), "{}", r.body);

    // Removing a seat someone sits in frees it.
    let r = send!(app, Method::POST, "/seats/1/0/1/take", Some(&bob));
    assert_eq!(r.status, StatusCode::OK);
    let (status, body) = send_json!(
        app,
        "/admin/rooms/1/plan",
        admin,
        &plan(2, 3, &[seat(1, 0, 1), seat(3, 1, 1)])
    );
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(r#""evicted":1"#), "{body}");

    // Logged-out visitors cannot sit.
    let r = send!(app, Method::POST, "/seats/1/1/0/take", None);
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[actix_web::test]
async fn templates_give_rooms_to_start_from() {
    let state = new_state();
    let app = app!(state);
    let (_, admin) = signup!(app, "alice", "");
    for template in ["rows", "tables", "empty"] {
        let r = send!(
            app,
            Method::POST,
            "/admin/rooms",
            Some(&admin),
            &[("name", template), ("template", template)]
        );
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{template}: {}", r.body);
    }
    let rooms = crate::store::rooms(&state.db()).unwrap();
    let seats: Vec<usize> = rooms.iter().map(crate::store::Room::seat_count).collect();
    assert_eq!(seats, [72, 84, 0]);
    for room in rooms {
        room.layout
            .clone()
            .validated()
            .expect("templates are valid plans");
    }
    let r = send!(
        app,
        Method::POST,
        "/admin/rooms",
        Some(&admin),
        &[("name", "x"), ("template", "castle")]
    );
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[actix_web::test]
async fn rooms_from_before_the_planner_become_plans() {
    let state = new_state();
    state
        .db()
        .execute(
            "INSERT INTO rooms (name, rows, cols, blocked, created_at) VALUES ('Old', 2, 3, '[\"0:1\"]', 0)",
            [],
        )
        .unwrap();
    let room = crate::store::room(&state.db(), 1).unwrap();
    assert_eq!((room.layout.width, room.layout.height), (3, 2));
    assert_eq!(room.seat_count(), 5);
    assert!(room.layout.seat_at((0, 1)).is_none());
    assert_eq!(room.label_of((1, 2)), "B3");
}

#[actix_web::test]
async fn messages_are_escaped_and_deletable_by_author_or_admin_only() {
    let state = new_state();
    let app = app!(state);
    let (_, admin) = signup!(app, "alice", "");
    let code = invite!(app, admin);
    let (_, bob) = signup!(app, "bob", &code);
    let code = invite!(app, admin);
    let (_, carol) = signup!(app, "carol", &code);

    let r = send!(
        app,
        Method::POST,
        "/messages",
        Some(&bob),
        &[("body", "hello <b>room</b>")]
    );
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("hello &lt;b&gt;room&lt;/b&gt;"));
    let r = send!(
        app,
        Method::POST,
        "/messages",
        None,
        &[("body", "anonymous")]
    );
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // The public beamer page shows it without a login.
    let r = send!(app, Method::GET, "/board", None);
    assert!(r.body.contains("hello &lt;b&gt;room&lt;/b&gt;"));

    let r = send!(app, Method::POST, "/messages/1/delete", Some(&carol));
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = send!(app, Method::POST, "/messages/1/delete", Some(&admin));
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("No messages yet"));
}

#[actix_web::test]
async fn polling_answers_no_content_when_nothing_changed() {
    let state = new_state();
    let app = app!(state);
    let (_, admin) = signup!(app, "alice", "");
    let version = state.version();
    let uri = format!("/live/messages?v={version}");
    let r = send!(app, Method::GET, &uri, Some(&admin));
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    send!(
        app,
        Method::POST,
        "/messages",
        Some(&admin),
        &[("body", "hi")]
    );
    let r = send!(app, Method::GET, &uri, Some(&admin));
    assert_eq!(r.status, StatusCode::OK);
}

#[actix_web::test]
async fn cross_site_requests_are_refused() {
    let state = new_state();
    let app = app!(state);
    let (_, alice) = signup!(app, "alice", "");

    let req = test::TestRequest::post()
        .uri("/messages")
        .cookie(alice.clone())
        .insert_header(("host", "seats.example"))
        .insert_header(("origin", "https://evil.example"))
        .set_form([("body", "hi")])
        .to_request();
    let resp = test::call_service(&app, req).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let req = test::TestRequest::post()
        .uri("/messages")
        .cookie(alice)
        .insert_header(("sec-fetch-site", "cross-site"))
        .set_form([("body", "hi")])
        .to_request();
    let resp = test::call_service(&app, req).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[actix_web::test]
async fn reusable_invites_work_until_deleted() {
    let state = new_state();
    let app = app!(state);
    let (_, admin) = signup!(app, "alice", "");

    let r = send!(
        app,
        Method::POST,
        "/admin/invites",
        Some(&admin),
        &[("note", "everyone"), ("reusable", "1")]
    );
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Reusable"));
    let start = r.body.find("signup?invite=").unwrap() + "signup?invite=".len();
    let code: String = r.body[start..]
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .collect();

    // Any number of people can join with it.
    signup!(app, "bob", &code);
    signup!(app, "carol", &code);
    let r = send!(app, Method::GET, &format!("/signup?invite={code}"), None);
    assert!(r.body.contains("Create account"), "{}", r.body);
    let r = send!(app, Method::GET, "/admin", Some(&admin));
    assert!(r.body.contains("2 sign-ups"), "{}", r.body);

    // Deleting it stops it; the accounts made with it stay.
    let r = send!(
        app,
        Method::POST,
        &format!("/admin/invites/{code}/delete"),
        Some(&admin)
    );
    assert_eq!(r.status, StatusCode::OK);
    let r = send!(
        app,
        Method::POST,
        "/signup",
        None,
        &[
            ("display_name", "Eve"),
            ("username", "eve"),
            ("password", "correct horse"),
            ("invite", code.as_str())
        ]
    );
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = send!(app, Method::GET, "/admin", Some(&admin));
    assert!(r.body.contains("@carol"));
}

#[actix_web::test]
async fn admins_can_grant_and_revoke_admin_but_not_for_themselves() {
    let state = new_state();
    let app = app!(state);
    let (_, alice) = signup!(app, "alice", "");
    let code = invite!(app, alice);
    let (_, bob) = signup!(app, "bob", &code);

    // Bob is not an admin yet and cannot promote himself.
    let r = send!(app, Method::POST, "/admin/users/2/grant-admin", Some(&bob));
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    let r = send!(
        app,
        Method::POST,
        "/admin/users/2/grant-admin",
        Some(&alice)
    );
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Remove admin"));
    let r = send!(app, Method::GET, "/admin", Some(&bob));
    assert_eq!(r.status, StatusCode::OK);

    // Nobody can drop their own rights, so an admin always remains.
    let r = send!(app, Method::POST, "/admin/users/2/revoke-admin", Some(&bob));
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // The new admin can demote and remove the first one.
    let r = send!(app, Method::POST, "/admin/users/1/revoke-admin", Some(&bob));
    assert_eq!(r.status, StatusCode::OK);
    let r = send!(app, Method::GET, "/admin", Some(&alice));
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = send!(app, Method::POST, "/admin/users/1/delete", Some(&bob));
    assert_eq!(r.status, StatusCode::OK);
    assert!(!r.body.contains("@alice"));

    let r = send!(app, Method::POST, "/admin/users/99/grant-admin", Some(&bob));
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[actix_web::test]
async fn donations_go_to_someone_else_and_show_up_everywhere() {
    let state = new_state();
    let app = app!(state);
    let (_, alice) = signup!(app, "alice", "");
    let code = invite!(app, alice);
    let (_, bob) = signup!(app, "bob", &code);

    let r = send!(app, Method::GET, "/donations?to=1", Some(&bob));
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.body
            .contains(r#"<option value="1" selected>alice</option>"#),
        "{}",
        r.body
    );
    // You cannot pick yourself.
    assert!(!r.body.contains(r#"<option value="2""#));

    let r = send!(
        app,
        Method::POST,
        "/donations",
        Some(&bob),
        &[("to", "1"), ("amount", "5,5"), ("message", "gg <wp>")]
    );
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(
        r.body.contains("You donated CHF 5.50 to alice."),
        "{}",
        r.body
    );

    for (form, status) in [
        (
            &[("to", "2"), ("amount", "5"), ("message", "")],
            StatusCode::BAD_REQUEST,
        ),
        (
            &[("to", "1"), ("amount", "0.1"), ("message", "")],
            StatusCode::BAD_REQUEST,
        ),
        (
            &[("to", "1"), ("amount", "lots"), ("message", "")],
            StatusCode::BAD_REQUEST,
        ),
        (
            &[("to", ""), ("amount", "5"), ("message", "")],
            StatusCode::BAD_REQUEST,
        ),
        (
            &[("to", "99"), ("amount", "5"), ("message", "")],
            StatusCode::NOT_FOUND,
        ),
    ] {
        let r = send!(app, Method::POST, "/donations", Some(&bob), form);
        assert_eq!(r.status, status, "{form:?}");
    }
    let r = send!(
        app,
        Method::POST,
        "/donations",
        None,
        &[("to", "1"), ("amount", "5")]
    );
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // Leaderboard and feed, escaped; and the beamer.
    let r = send!(app, Method::GET, "/donations", Some(&alice));
    assert!(r.body.contains("CHF 5.50"));
    assert!(r.body.contains("gg &lt;wp&gt;"));
    assert!(r.body.contains("Most received"));
    let r = send!(app, Method::GET, "/board", None);
    assert!(r.body.contains("Donations"));
    assert!(r.body.contains("gg &lt;wp&gt;"));

    // Only admins delete donations.
    let r = send!(app, Method::POST, "/donations/1/delete", Some(&bob));
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = send!(app, Method::POST, "/donations/1/delete", Some(&alice));
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("No donations yet"));
    let r = send!(app, Method::POST, "/admin/donations/clear", Some(&bob));
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = send!(app, Method::POST, "/admin/donations/clear", Some(&alice));
    assert_eq!(r.status, StatusCode::OK);
}

#[actix_web::test]
async fn cam_rooms_relay_setup_messages_between_their_members() {
    let state = new_state();
    let app = app!(state);
    let (_, alice) = signup!(app, "alice", "");
    let code = invite!(app, alice);
    let (_, bob) = signup!(app, "bob", &code);
    let code = invite!(app, alice);
    let (_, carol) = signup!(app, "carol", &code);

    let r = send!(
        app,
        Method::POST,
        "/cams",
        Some(&bob),
        &[("name", "Chill <corner>")]
    );
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(r.location.as_deref(), Some("/cams/1"));
    let r = send!(app, Method::GET, "/cams/1", Some(&carol));
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Chill &lt;corner&gt;"));
    assert!(r.body.contains("/static/cams.js"));

    let peer = |body: &str| -> String {
        serde_json::from_str::<serde_json::Value>(body).unwrap()["peer"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (status, body) = send_json!(
        app,
        "/cams/1/join",
        bob,
        &serde_json::json!({ "video": true, "audio": true })
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let b = peer(&body);
    let (_, body) = send_json!(app, "/cams/1/join", carol, &serde_json::json!({}));
    let c = peer(&body);

    // The list shows who is in the room.
    let r = send!(app, Method::GET, "/cams", Some(&alice));
    assert!(r.body.contains("2 in the room"), "{}", r.body);

    let offer = serde_json::json!({ "peer": b, "signals": [{ "to": c, "data": { "description": { "type": "offer", "sdp": "x" } } }] });
    let (status, _) = send_json!(app, "/cams/1/signal", bob, &offer);
    assert_eq!(status, StatusCode::NO_CONTENT);
    // Nobody can send as someone else's peer.
    let (status, _) = send_json!(app, "/cams/1/signal", alice, &offer);
    assert_eq!(status, StatusCode::GONE);

    let r = send!(
        app,
        Method::GET,
        &format!("/cams/1/poll?peer={c}&after=0&video=0&audio=0"),
        Some(&carol)
    );
    assert_eq!(r.status, StatusCode::OK);
    let update: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(update["peers"].as_array().unwrap().len(), 2);
    assert_eq!(update["signals"][0]["from"], b.as_str());
    assert_eq!(update["signals"][0]["data"]["description"]["type"], "offer");
    // Polling with someone else's peer id gets nothing.
    let r = send!(
        app,
        Method::GET,
        &format!("/cams/1/poll?peer={c}&after=0"),
        Some(&alice)
    );
    assert_eq!(r.status, StatusCode::GONE);

    // Only whoever opened the room (or an admin) closes it; everyone in it is sent out.
    let r = send!(app, Method::POST, "/cams/1/delete", Some(&carol));
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = send!(app, Method::POST, "/cams/1/delete", Some(&bob));
    assert_eq!(r.status, StatusCode::OK);
    let r = send!(
        app,
        Method::GET,
        &format!("/cams/1/poll?peer={c}&after=0"),
        Some(&carol)
    );
    assert_eq!(r.status, StatusCode::GONE);
    let (status, _) = send_json!(app, "/cams/1/join", carol, &serde_json::json!({}));
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Leaving takes you out of the list.
    let r = send!(app, Method::POST, "/cams", Some(&alice), &[("name", "Two")]);
    let room = r.location.unwrap();
    let (_, body) = send_json!(app, &format!("{room}/join"), alice, &serde_json::json!({}));
    let a = peer(&body);
    let (status, _) = send_json!(
        app,
        &format!("{room}/leave"),
        alice,
        &serde_json::json!({ "peer": a })
    );
    assert_eq!(status, StatusCode::NO_CONTENT);
    let r = send!(app, Method::GET, "/cams", Some(&alice));
    assert!(r.body.contains("Nobody here yet"));
}
