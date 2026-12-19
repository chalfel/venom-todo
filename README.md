# venom-todo

A to-do list over HTTP, kept in PostgreSQL, written in [Rattle](https://github.com/anthropics/rattle).
It is an example of three libraries working together:

- [venom](https://github.com/chalfel/venom), the HTTP framework,
- [fang](https://github.com/chalfel/fang), the PostgreSQL driver,
- [coil](https://github.com/chalfel/coil), the async runtime under both.

> **Status: an example, in alpha like its libraries.** Rattle's compiler builds it with every proof
> checked, so the whole program is proved memory safe, down to the system calls. It has no TLS and no
> authentication: it shows how the pieces fit, and isn't something to put on the internet as it is.

```
$ curl -X POST localhost:8080/todos -d '{"title": "try Rattle"}'
{"id":1,"title":"try Rattle","done":false,"created_at":"2026-12-19T14:13:27Z"}
$ curl -X PATCH localhost:8080/todos/1 -d '{"done": true}'
{"id":1,"title":"try Rattle","done":true,"created_at":"2026-12-19T14:13:27Z"}
$ curl localhost:8080/todos?done=true
[{"id":1,"title":"try Rattle","done":true,"created_at":"2026-12-19T14:13:27Z"}]
```

| | |
|---|---|
| `GET /todos`, `GET /todos?done=true` | All of them, or a part |
| `POST /todos` | A new one, from `{"title": "..."}` |
| `GET /todos/:id` | One |
| `PATCH /todos/:id` | A new `title`, a new `done`, or both |
| `DELETE /todos/:id` | Gone |
| `GET /health` | Answers without the database |

## How it is put together

`src/main.rs` is the whole app, in about 300 lines:

- **State per thread.** Every thread runs its own event loop and gets its own `fang::Pool`, through
  `App::with_state`. Nothing is shared between threads, so there is no lock anywhere.
- **Async handlers.** A handler awaits its query, and its thread serves other connections meanwhile.
  With more clients than database connections, the rest wait their turn in the pool.
- **Parameters, not string building.** Every value from a client goes to PostgreSQL as a parameter.
- **Settings from the environment**, a table that is created at start, and a clean stop on `SIGTERM`.

`src/json.rs` is just enough JSON for this API, since Rattle has no JSON library yet.

## Running it

Rattle only targets x86-64 Linux. Build its compiler first (see Rattle's README), check this repository
out beside it, and point `local_path_override` in `MODULE.bazel` at Rattle's `rattle/` folder. Bazel
fetches venom, fang and coil by itself.

```sh
docker compose up -d   # PostgreSQL, with the user, password and database that the app defaults to
bazel run //:todo      # checks every proof, then serves on port 8080
```

| Variable | Default | |
|---|---|---|
| `PORT` | 8080 | |
| `THREADS` | one per processor | |
| `POOL_SIZE` | 2 | Database connections per thread, so `THREADS * POOL_SIZE` in all |
| `DATABASE_HOST` | 127.0.0.1 | An IPv4 address: the driver doesn't resolve names yet |
| `DATABASE_PORT` | 5432 | |
| `DATABASE_USER`, `DATABASE_PASSWORD`, `DATABASE_NAME` | todo | |

## Numbers

Built by Rattle at O3 with proofs, on an i7-14700F (28 threads, so 112 database connections at
`POOL_SIZE=4`), with PostgreSQL 18 in Docker and `wrk -t8 -c256` all on the same machine.

| | |
|---|---|
| `GET /health` | 1.69M req/s |
| `GET /todos/1`, which is one query | 214K req/s, p99 3.1 ms |
| `POST /todos`, which is one insert | 49K req/s, p99 10 ms |

Everything shares one processor here, PostgreSQL included, so these say that the app isn't what limits
it, and little else.

## Testing

```sh
./shim/test.sh              # builds with rustc, starts PostgreSQL in Docker, and runs tests/api.py
./shim/test.sh bazel-bin/todo   # the same tests against Rattle's build
```

`tests/api.py` uses the API over real sockets: every route, titles with quotes, escapes and emoji,
malformed bodies, more clients than database connections, and stopping. The rustc build needs
checkouts of coil, fang and venom beside this one. CI runs both: the rustc build, and Rattle's build with every proof checked, in the
[rattlec](https://github.com/chalfel/rattlec) image.

## License

Apache-2.0
