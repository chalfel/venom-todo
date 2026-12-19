//! A to-do list over HTTP, kept in PostgreSQL: the venom framework, the fang
//! driver and the coil runtime working together.
//!
//! Every thread runs its own event loop and has its own small pool of
//! database connections, so a request never waits on a lock, and a query that
//! is under way never holds up the thread's other connections.

mod json;

use std::time::Duration;

use coil::{Handle, Runtime};
use fang::{Client, Config, Error, Pool, Rows};
use venom::{App, Pending, Request, Response, Scope};

use json::Value;

const SCHEMA: &str = "create table if not exists todos (
    id bigserial primary key,
    title text not null,
    done boolean not null default false,
    created_at timestamptz not null default now()
)";

/// The longest title that is accepted, in bytes.
const MAX_TITLE: usize = 500;

const LIST: &str = "select id, title, done, to_char(created_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')
    from todos where $1::boolean is null or done = $1::boolean order by id limit 1000";
const SHOW: &str = "select id, title, done, to_char(created_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')
    from todos where id = $1::bigint";
const CREATE: &str = "insert into todos (title) values ($1)
    returning id, title, done, to_char(created_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')";
const UPDATE: &str = "update todos set title = coalesce($2, title), done = coalesce($3::boolean, done)
    where id = $1::bigint
    returning id, title, done, to_char(created_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')";
const DELETE: &str = "delete from todos where id = $1::bigint";

/// What each thread keeps for its handlers.
struct State {
    pool: Pool,
}

// ---- Settings, which come from the environment

fn setting(name: &str, default: &str) -> String {
    match std::env::var(name) {
        Ok(value) => value,
        Err(_) => default.to_string(),
    }
}

fn number(name: &str, default: u64) -> u64 {
    setting(name, "").parse::<u64>().unwrap_or(default)
}

fn database() -> Config {
    // The driver doesn't resolve names yet, so the host is an IPv4 address.
    let mut address = [127u8, 0, 0, 1];
    let host = setting("DATABASE_HOST", "127.0.0.1");
    let mut i = 0;
    for part in host.split('.') {
        if i < 4 {
            address[i] = part.parse::<u8>().unwrap_or(address[i]);
        }
        i += 1;
    }
    Config::new(&setting("DATABASE_USER", "todo"))
        .address(address[0], address[1], address[2], address[3])
        .port(number("DATABASE_PORT", 5432) as u16)
        .password(&setting("DATABASE_PASSWORD", "todo"))
        .database(&setting("DATABASE_NAME", "todo"))
}

fn state(handle: &Handle) -> State {
    State { pool: Pool::new(handle, database(), number("POOL_SIZE", 2) as usize) }
}

// ---- Responses

fn problem(response: &mut Response<'_>, status: u16, message: &str) {
    let mut body = b"{\"error\":".to_vec();
    json::string(&mut body, message.as_bytes());
    body.push(b'}');
    response.send(status, b"application/json", &body);
}

/// The answer when the database fails. The details go to the log, not to the client.
fn unavailable(response: &mut Response<'_>, error: &Error) {
    println!("todo: database: {}", String::from_utf8_lossy(&error.text()));
    problem(response, 503, "the database is unavailable");
}

fn write_todo(out: &mut Vec<u8>, rows: &Rows, row: usize) {
    out.extend_from_slice(b"{\"id\":");
    out.extend_from_slice(rows.get(row, 0).unwrap_or(b"0"));
    out.extend_from_slice(b",\"title\":");
    json::string(out, rows.get(row, 1).unwrap_or(b""));
    out.extend_from_slice(b",\"done\":");
    out.extend_from_slice(if rows.get_bool(row, 2) == Some(true) { b"true" } else { b"false" });
    out.extend_from_slice(b",\"created_at\":");
    json::string(out, rows.get(row, 3).unwrap_or(b""));
    out.push(b'}');
}

/// Sends the one to-do in `rows`, or a 404 if there is none.
fn send_one(response: &mut Response<'_>, status: u16, rows: &Rows) {
    if rows.is_empty() {
        problem(response, 404, "no such to-do");
        return;
    }
    let mut body = Vec::with_capacity(128);
    write_todo(&mut body, rows, 0);
    response.send(status, b"application/json", &body);
}

// ---- Requests

/// The `:id` of the path, if it is a number that fits a `bigint`.
fn id_of<'a>(request: &Request<'a>) -> Option<&'a [u8]> {
    let id = request.param(0);
    if id.is_empty() || id.len() > 18 || !id.iter().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(id)
}

/// What a client may set.
struct Changes {
    title: Option<Vec<u8>>,
    done: Option<bool>,
}

/// Reads the body's `title` and `done`, or says what is wrong with it.
fn changes(body: &[u8]) -> Result<Changes, &'static str> {
    let fields = match json::object(body) {
        Some(fields) => fields,
        None => return Err("the body must be a JSON object"),
    };
    let mut changes = Changes { title: None, done: None };
    for (name, value) in fields {
        if name == b"title" {
            match value {
                Value::Text(title) => {
                    let trimmed = title.trim_ascii();
                    if trimmed.is_empty() {
                        return Err("title must not be empty");
                    }
                    if trimmed.len() > MAX_TITLE {
                        return Err("title is too long");
                    }
                    changes.title = Some(trimmed.to_vec());
                }
                _ => return Err("title must be a string"),
            }
        } else if name == b"done" {
            match value {
                Value::Bool(done) => changes.done = Some(done),
                _ => return Err("done must be true or false"),
            }
        }
    }
    Ok(changes)
}

// ---- Handlers

fn health(_request: &Request<'_>, response: &mut Response<'_>, _state: &State) {
    response.json(b"{\"status\":\"ok\"}");
}

fn missing(_request: &Request<'_>, response: &mut Response<'_>, _state: &State) {
    problem(response, 404, "no such route");
}

/// `GET /todos`, or `GET /todos?done=true` for a part of them.
fn list(mut scope: Scope<'_, State>) -> Pending<'_> {
    Box::pin(async move {
        let query = scope.request.query();
        let done: Option<&[u8]> = if query == b"done=true" {
            Some(b"true")
        } else if query == b"done=false" {
            Some(b"false")
        } else {
            None
        };
        match scope.state.pool.execute(LIST, &[done]).await {
            Ok(rows) => {
                let mut body = Vec::with_capacity(64 + rows.len() * 96);
                body.push(b'[');
                let mut row = 0;
                while row < rows.len() {
                    if row > 0 {
                        body.push(b',');
                    }
                    write_todo(&mut body, &rows, row);
                    row += 1;
                }
                body.push(b']');
                scope.response.json(&body);
            }
            Err(error) => unavailable(&mut scope.response, &error),
        }
    })
}

/// `POST /todos` with `{"title": "..."}`.
fn create(mut scope: Scope<'_, State>) -> Pending<'_> {
    Box::pin(async move {
        let title = match changes(scope.request.body()) {
            Ok(Changes { title: Some(title), .. }) => title,
            Ok(_) => return problem(&mut scope.response, 422, "title is required"),
            Err(message) => return problem(&mut scope.response, 422, message),
        };
        match scope.state.pool.execute(CREATE, &[Some(&title)]).await {
            Ok(rows) => send_one(&mut scope.response, 201, &rows),
            Err(error) => unavailable(&mut scope.response, &error),
        }
    })
}

/// `GET /todos/:id`
fn show(mut scope: Scope<'_, State>) -> Pending<'_> {
    Box::pin(async move {
        let id = match id_of(scope.request) {
            Some(id) => id,
            None => return problem(&mut scope.response, 404, "no such to-do"),
        };
        match scope.state.pool.execute(SHOW, &[Some(id)]).await {
            Ok(rows) => send_one(&mut scope.response, 200, &rows),
            Err(error) => unavailable(&mut scope.response, &error),
        }
    })
}

/// `PATCH /todos/:id` with a `title`, a `done`, or both.
fn update(mut scope: Scope<'_, State>) -> Pending<'_> {
    Box::pin(async move {
        let id = match id_of(scope.request) {
            Some(id) => id,
            None => return problem(&mut scope.response, 404, "no such to-do"),
        };
        let changes = match changes(scope.request.body()) {
            Ok(changes) => changes,
            Err(message) => return problem(&mut scope.response, 422, message),
        };
        if changes.title.is_none() && changes.done.is_none() {
            return problem(&mut scope.response, 422, "nothing to change");
        }
        let title: Option<&[u8]> = match &changes.title {
            Some(title) => Some(title),
            None => None,
        };
        let done: Option<&[u8]> = match changes.done {
            Some(true) => Some(b"true"),
            Some(false) => Some(b"false"),
            None => None,
        };
        match scope.state.pool.execute(UPDATE, &[Some(id), title, done]).await {
            Ok(rows) => send_one(&mut scope.response, 200, &rows),
            Err(error) => unavailable(&mut scope.response, &error),
        }
    })
}

/// `DELETE /todos/:id`
fn remove(mut scope: Scope<'_, State>) -> Pending<'_> {
    Box::pin(async move {
        let id = match id_of(scope.request) {
            Some(id) => id,
            None => return problem(&mut scope.response, 404, "no such to-do"),
        };
        match scope.state.pool.execute(DELETE, &[Some(id)]).await {
            Ok(rows) if rows.affected == 0 => problem(&mut scope.response, 404, "no such to-do"),
            Ok(_) => scope.response.status(204),
            Err(error) => unavailable(&mut scope.response, &error),
        }
    })
}

// ---- Starting

/// Creates the table if it isn't there, waiting a while for a database that
/// is still starting.
fn migrate() -> bool {
    let runtime = match Runtime::new() {
        Ok(runtime) => runtime,
        Err(_) => return false,
    };
    let handle = runtime.handle();
    runtime.block_on(async move {
        let mut tries = 0;
        loop {
            match Client::connect(&handle, &database()).await {
                Ok(mut client) => {
                    let created = client.query(SCHEMA).await;
                    if let Err(error) = &created {
                        println!("todo: could not create the table: {}", String::from_utf8_lossy(&error.text()));
                    }
                    client.close().await;
                    return created.is_ok();
                }
                Err(error) => {
                    tries += 1;
                    if tries == 30 {
                        println!("todo: could not reach the database: {}", String::from_utf8_lossy(&error.text()));
                        return false;
                    }
                    handle.sleep(Duration::from_millis(500)).await;
                }
            }
        }
    })
}

fn main() {
    if !migrate() {
        std::process::exit(1);
    }
    let port = number("PORT", 8080) as u16;
    println!("todo: listening on port {}", port);
    let status = App::with_state(state)
        .get("/health", health)
        .get_async("/todos", list)
        .post_async("/todos", create)
        .get_async("/todos/:id", show)
        .patch_async("/todos/:id", update)
        .delete_async("/todos/:id", remove)
        .not_found(missing)
        .threads(number("THREADS", 0) as usize)
        .max_body(64 * 1024)
        .listen(port);
    if status < 0 {
        println!("todo: could not listen on port {} (error {})", port, -status);
        std::process::exit(1);
    }
    println!("todo: stopped");
}
