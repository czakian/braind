mod feedback;
mod mcp;
mod store;
#[cfg(test)]
mod tests;
mod web;

use anyhow::Result;
use store::Store;

fn main() -> Result<()> {
    let store = Store::open()?;
    match std::env::args().nth(1).as_deref() {
        None | Some("mcp") => mcp::run(&store),
        Some("serve") => tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?
            .block_on(web::run(store)),
        Some("sweep") => {
            println!("{}", web::sweep(&store)?);
            Ok(())
        }
        _ => anyhow::bail!("usage: braind-artifacts [mcp|serve|sweep]"),
    }
}
