#[path = "judge_trial/mod.rs"]
mod judge_trial;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match judge_trial::run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("judge_trial: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
