//! Живая проба инструмента «скриншот в файл»: захват, PNG, запись на диск.
//!
//! ```text
//! cargo run -p ixi-autonomy --example screenshot_probe
//! ```
//!
//! Печатает путь к файлу, размеры и время каждого шага. Проба пишет только
//! в каталог данных IXI (`screens`) и ничего не меняет на экране.

#![allow(clippy::expect_used)]

use std::time::Instant;

use ixi_autonomy::tools::ScreenShotTool;
use ixi_core::result::OperationStatus;
use ixi_tasks::executor::ToolExecutor;
use tokio_util::sync::CancellationToken;

fn main() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("однопоточный рантайм");
    let started = Instant::now();
    let result = runtime.block_on(ScreenShotTool.execute("{}", &CancellationToken::new()));
    let elapsed = started.elapsed();

    match result.status {
        OperationStatus::Ok => {
            println!(
                "готово за {} мс: {}",
                elapsed.as_millis(),
                result.data.as_deref().unwrap_or_default()
            );
        }
        _ => {
            println!("не удалось: {result:?}");
            std::process::exit(1);
        }
    }
}
