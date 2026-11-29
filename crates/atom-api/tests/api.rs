//! The API against a real PostgreSQL. The tests wipe it and share it, so they run one at a time:
//! `ATOM_TEST_DATABASE_URL=postgres://atom:atom@localhost:55432/atom cargo test -p atom-api -- --ignored --test-threads=1`.

#[cfg(test)]
mod tests {
    use std::{env, sync::Arc};

    use atom_api::{CustomerId, Single, app, customer, seed};
    use atom_core::RouteKey;
    use sqlx::{PgPool, postgres::PgPoolOptions};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    const CONFIG: seed::Config = seed::Config {
        seed: 3,
        customers: 300,
        sessions_per_customer: 10,
    };

    async fn seeded() -> (PgPool, String) {
        let url = env::var("ATOM_TEST_DATABASE_URL")
            .expect("ATOM_TEST_DATABASE_URL names a database that may be wiped");
        let pool = PgPoolOptions::new()
            .connect(&url)
            .await
            .expect("the database is up");
        seed::run(&pool, CONFIG).await.expect("seeding works");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let address = listener.local_addr().expect("a bound address").to_string();
        let router = app::router(Arc::new(Single::new(pool.clone())));
        tokio::spawn(async move { axum::serve(listener, router).await });
        (pool, address)
    }

    /// One request, and the status line and body of the answer.
    async fn request(address: &str, method: &str, path: &str, body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(address).await.expect("the server is up");
        let message = format!(
            "{method} {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(message.as_bytes()).await.expect("sent");
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.expect("read");
        let status = answer[9..12].parse().expect("a status code");
        let body = answer.split_once("\r\n\r\n").map_or("", |(_, body)| body);
        (status, body.to_owned())
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL, see the file comment"]
    async fn seeded_rows_carry_the_hash_of_their_customer() {
        let (pool, _) = seeded().await;
        let expected = customer::hash_column(CustomerId(42).route_hash());
        for (table, key) in [
            ("customers", "id"),
            ("vehicles", "customer_id"),
            ("parking_sessions", "customer_id"),
        ] {
            let wrong: i64 = sqlx::query_scalar(&format!(
                "SELECT count(*) FROM {table} WHERE {key} = 42 AND route_hash <> $1"
            ))
            .bind(expected)
            .fetch_one(&pool)
            .await
            .expect("counted");
            assert_eq!(
                wrong, 0,
                "every {table} row of customer 42 has the customer's hash"
            );
        }
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL, see the file comment"]
    async fn a_session_can_be_started_and_ended_once() {
        let (_, address) = seeded().await;
        let (status, body) = request(&address, "GET", "/customers/7/vehicles", "").await;
        assert_eq!(status, 200, "a seeded customer has vehicles");
        assert!(body.contains("plate"), "the vehicles are listed: {body}");

        let (status, body) = request(
            &address,
            "POST",
            "/customers/7/sessions",
            r#"{"vehicle_id":1}"#,
        )
        .await;
        assert_eq!(status, 200, "a session starts: {body}");
        let id: String = body.chars().filter(char::is_ascii_digit).collect();

        let path = format!("/customers/7/sessions/{id}/end");
        assert_eq!(
            request(&address, "POST", &path, "").await.0,
            200,
            "an open session ends"
        );
        assert_eq!(
            request(&address, "POST", &path, "").await.0,
            404,
            "an ended session does not end twice"
        );
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL, see the file comment"]
    async fn bad_requests_are_refused_with_a_status() {
        let (_, address) = seeded().await;
        assert_eq!(
            request(&address, "GET", "/customers/abc/vehicles", "")
                .await
                .0,
            400,
            "a customer id that is not a number"
        );
        assert_eq!(
            request(&address, "POST", "/customers/7/sessions/999999999/end", "")
                .await
                .0,
            404,
            "ending a session that does not exist"
        );
        assert_eq!(
            request(&address, "POST", "/customers/7/sessions", "")
                .await
                .0,
            400,
            "starting a session without a body"
        );
    }
}
