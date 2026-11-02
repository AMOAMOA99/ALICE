//! Разовый замер: сколько символов в схеме каждого инструмента моста.
//!
//! Схемы вычитаются из бюджета контекста модели, поэтому их суммарный вес
//! важно знать при изменении набора инструментов.

fn main() -> Result<(), String> {
    let bridge = ixi_runtime::build_tool_bridge()?;
    let mut total = 0;
    for spec in bridge.specs() {
        let size = spec.name.len() + spec.description.len() + spec.parameters.to_string().len();
        total += size;
        println!("{size:>5}  {}", spec.name);
    }
    println!("-----\n{total:>5}  всего");
    Ok(())
}
