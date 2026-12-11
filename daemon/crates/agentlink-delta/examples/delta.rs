//! `cargo run --release -p agentlink-delta --example delta -- create BASE NEW PATCH` (or `apply BASE PATCH
//! NEW`): makes or applies a patch and says how long it took.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [op, first, second, out_path] = args.as_slice() else {
        eprintln!("usage: delta create BASE NEW PATCH | delta apply BASE PATCH NEW");
        std::process::exit(2);
    };
    let (base, other) = (std::fs::read(first)?, std::fs::read(second)?);
    let started = std::time::Instant::now();
    let out = match op.as_str() {
        "create" => agentlink_delta::create_patch(&base, &other),
        "apply" => agentlink_delta::apply_patch(&base, &other)?,
        _ => return Err("create or apply".into()),
    };
    eprintln!(
        "{op}: {} bytes in {:.2} s",
        out.len(),
        started.elapsed().as_secs_f64()
    );
    std::fs::write(out_path, out)?;
    Ok(())
}
