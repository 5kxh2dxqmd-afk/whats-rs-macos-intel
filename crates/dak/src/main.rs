#![cfg_attr(any(not(debug_assertions), feature = "preview"), windows_subsystem = "windows")]
use dak::{engine, platform, store::Store, ui};
use tokio::sync::mpsc::unbounded_channel;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let data = platform::data_dir();
    std::fs::create_dir_all(&data)?;
    // Two copies on one login would knock each other offline.
    let lock = std::fs::File::create(data.join("lock"))?;
    if lock.try_lock().is_err() {
        return Ok(());
    }
    platform::register();
    let db = data.join("dak.db");
    let (writer, reader) = (Store::open(&db)?, Store::open(&db)?);
    let (ui_tx, ui_rx) = unbounded_channel();
    let (command_tx, command_rx) = unbounded_channel();
    let config = engine::Config::locate(data.clone());
    std::thread::spawn(move || dak::bundle::tidy(&data));
    let engine = std::thread::Builder::new().name("engine".into()).spawn(move || engine::run(config, writer, ui_tx, command_rx))?;
    let result = ui::run(reader, command_tx.clone(), ui_rx);
    let _ = command_tx.send(engine::Command::Shutdown);
    let _ = engine.join();
    drop(lock);
    Ok(result?)
}
