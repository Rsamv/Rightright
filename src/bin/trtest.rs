// 控制台诊断程序：
// 1. trtest.exe "文本" [目标语言Bing代码] —— 验证翻译接口
// 2. trtest.exe --mem-query <dir> <文本> [目标语言Bing代码] —— 走完整 RR 查词逻辑（先查记忆命中秒开+touch_hit，未命中调用翻译并写入）
// 3. trtest.exe --mem-remove <dir> <文本> —— 移出记忆条目
use rr::{memory, translate};
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|s| s.as_str()) == Some("--mem-query") {
        let dir = Path::new(args.get(2).expect("缺少目录参数"));
        let text = args.get(3).expect("缺少文本参数");
        let to = args.get(4).map(|s| s.as_str()).unwrap_or("zh-Hans");
        if let Some(hit) = memory::lookup(dir, text, to) {
            let updated = memory::touch_hit(dir, text).unwrap().unwrap_or(hit.entry);
            println!(
                "HIT key={} lookup={} j={} rr={} meanings={:?}",
                updated.normalized_key,
                updated.lookup_count,
                updated.jadense_lookup_count,
                updated.rr_lookup_count,
                updated.meanings.iter().map(|m| (&m.target_language, &m.text, m.count)).collect::<Vec<_>>()
            );
            return;
        }
        let translated = translate::translate(text, to).expect("翻译失败");
        let res = memory::record_translation(dir, text, &translated, to, Some("RR CLI Test")).unwrap();
        println!(
            "MISS_RECORDED key={} lookup={} j={} rr={} meanings={:?}",
            res.entry.normalized_key,
            res.entry.lookup_count,
            res.entry.jadense_lookup_count,
            res.entry.rr_lookup_count,
            res.entry.meanings.iter().map(|m| (&m.target_language, &m.text, m.count)).collect::<Vec<_>>()
        );
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("--mem-remove") {
        let dir = Path::new(args.get(2).expect("缺少目录参数"));
        let text = args.get(3).expect("缺少文本参数");
        let removed = memory::remove_entry(dir, text).unwrap();
        println!("REMOVED={removed}");
        return;
    }

    let text = args.get(1).cloned().unwrap_or_else(|| "Hello, world!".to_string());
    let to = args.get(2).cloned().unwrap_or_else(|| "zh-Hans".to_string());
    println!("输入: {text}\n目标: {to}");
    match translate::translate(&text, &to) {
        Ok(t) => println!("译文: {t}"),
        Err(e) => println!("失败: {e}"),
    }
}
