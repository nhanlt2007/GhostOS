//! Release-mode entry point, sharing exactly the same measurements as ghost bench.
fn main() -> std::io::Result<()> {
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_ghost"))
        .arg("bench")
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other("benchmark failed"));
    }
    Ok(())
}
