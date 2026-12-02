#[macro_use]
extern crate rocket;

use cornelius_codes::{logic, GameState};
use log::{info, warn};
use rocket::fairing::AdHoc;
use rocket::http::Status;
use rocket::serde::json::Json;
use serde_json::{json, Value};
use std::env;

#[get("/")]
fn handle_index() -> Json<Value> {
    logic::get_info()
}

#[post("/start", format = "json", data = "<start_req>")]
fn handle_start(start_req: Json<GameState>) -> Status {
    logic::start(
        &start_req.game,
        &start_req.turn,
        &start_req.board,
        &start_req.you,
    );

    Status::Ok
}

#[post("/move", format = "json", data = "<move_req>")]
async fn handle_move(move_req: Json<GameState>) -> Json<Value> {
    let state = move_req.into_inner();
    // Thinking takes most of the turn's time budget, so it runs on a blocking
    // thread instead of holding up the server's async workers (and other games).
    let chosen = rocket::tokio::task::spawn_blocking(move || {
        logic::get_move(&state.game, &state.turn, &state.board, &state.you)
    })
    .await
    .unwrap_or_else(|error| {
        warn!("move thread failed: {}", error);
        "up"
    });

    Json(json!({ "move": chosen }))
}

#[post("/end", format = "json", data = "<end_req>")]
fn handle_end(end_req: Json<GameState>) -> Status {
    logic::end(&end_req.game, &end_req.turn, &end_req.board, &end_req.you);

    Status::Ok
}

#[launch]
fn rocket() -> _ {
    if let Ok(port) = env::var("PORT") {
        env::set_var("ROCKET_PORT", &port);
    }
    if env::var("RUST_LOG").is_err() {
        env::set_var("RUST_LOG", "info");
    }
    env_logger::init();
    info!("Starting Battlesnake Server...");
    rocket::build()
        .attach(AdHoc::on_response("Server ID Middleware", |_, res| {
            Box::pin(async move {
                res.set_raw_header("Server", "battlesnake/github/cornelius-codes");
            })
        }))
        .mount(
            "/",
            routes![handle_index, handle_start, handle_move, handle_end],
        )
}
