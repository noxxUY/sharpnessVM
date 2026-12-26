//! `sharpnessvm-helper COM1`: serves the host over that port. `-` uses the standard input and output.

fn main() {
    let name = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: sharpnessvm-helper <COM1 | path of a pipe | ->");
        std::process::exit(2);
    });
    if let Err(e) = serve(&name) {
        eprintln!("{name}: {e}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn serve(name: &str) -> std::io::Result<()> {
    use guest_helper::{port::Port, server};
    if name == "-" {
        return server::serve(std::io::stdin().lock(), std::io::stdout());
    }
    let port = Port::open(name)?;
    server::serve(port.try_clone()?, port)
}

#[cfg(not(windows))]
fn serve(_: &str) -> std::io::Result<()> {
    Err(std::io::Error::other("this program is for Windows"))
}
