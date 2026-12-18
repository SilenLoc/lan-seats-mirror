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

#[actix_web::test]
async fn users_can_only_take_free_seats_and_free_their_own() {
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
        "/admin/rooms",
        Some(&admin),
        &[("name", "Hall"), ("rows", "2"), ("cols", "2")]
    );
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Created"));

    let r = send!(app, Method::POST, "/seats/1/0/0/take", Some(&bob));
    assert_eq!(r.status, StatusCode::OK);
    let r = send!(app, Method::POST, "/seats/1/0/0/take", Some(&carol));
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(r.body.contains("toast-item"), "errors are shown as a toast");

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

    // The admin cannot turn an occupied seat into a gap, but can clear it first.
    let r = send!(
        app,
        Method::POST,
        "/admin/rooms/1/seats/0/0/toggle",
        Some(&admin)
    );
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = send!(
        app,
        Method::POST,
        "/admin/rooms/1/seats/0/0/clear",
        Some(&admin)
    );
    assert_eq!(r.status, StatusCode::OK);
    let r = send!(
        app,
        Method::POST,
        "/admin/rooms/1/seats/0/0/toggle",
        Some(&admin)
    );
    assert_eq!(r.status, StatusCode::OK);
    let r = send!(app, Method::POST, "/seats/1/0/0/take", Some(&bob));
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Shrinking the room drops seats outside it.
    let r = send!(app, Method::POST, "/seats/1/1/1/take", Some(&bob));
    assert_eq!(r.status, StatusCode::OK);
    let r = send!(
        app,
        Method::POST,
        "/admin/rooms/1",
        Some(&admin),
        &[("name", "Hall"), ("rows", "1"), ("cols", "2")]
    );
    assert!(
        r.body.contains("1 person sat outside the room"),
        "{}",
        r.body
    );

    // Logged-out visitors cannot sit.
    let r = send!(app, Method::POST, "/seats/1/0/1/take", None);
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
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
