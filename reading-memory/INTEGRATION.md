# RR（Rightright）↔ Jadense in Zotero 划词记忆联动交接文档

本文件用于将 `D:\pyhtonproject\Rightright`（RR）接入与 **Jadense in Zotero v2.1.0.2** 共享的划词记忆库。

---

## 1. 共享存储位置与文件

默认共享目录（本机）：

```text
D:\pyhtonproject\Rightright\reading-memory\
├── memory.json         # 共享主数据文件（UTF-8 JSON，schemaVersion: 1）
├── 划词记忆库.md        # 自动渲染的可读 Markdown 文档（分 单词 / 短语 / 句子（元学习））
└── INTEGRATION.md      # 本交接文档
```

> 建议在 RR 的 `%APPDATA%\RR\config.json`（`src/config.rs`）增加可选字段：
> `reading_memory_dir: Option<String>`，默认指向 `D:\pyhtonproject\Rightright\reading-memory`（或相对于 `rr.exe` 同级的 `reading-memory` 目录），这样用户改路径时两端可指向同一目录。
> Jadense 侧对应偏好键：`extensions.jadenseInZotero.readingMemoryDirectory`（默认 `D:\pyhtonproject\Rightright\reading-memory`）与 `extensions.jadenseInZotero.readingMemoryEnabled`（默认 `true`）。

---

## 2. `memory.json` Schema（`schemaVersion: 1`）

```json
{
  "schemaVersion": 1,
  "updatedAt": "2026-12-23T06:30:00.000Z",
  "entries": [
    {
      "id": "mem:a1b2c3d4",
      "normalizedKey": "visually-grounded",
      "text": "visually-grounded",
      "kind": "word",
      "lookupCount": 3,
      "jadenseLookupCount": 2,
      "rrLookupCount": 1,
      "firstSeenAt": "2026-12-23T06:00:00.000Z",
      "lastSeenAt": "2026-12-23T06:30:00.000Z",
      "meanings": [
        {
          "id": "m:1234abcd",
          "text": "视觉锚定",
          "targetLanguage": "zh-CN",
          "sourceLanguage": "en",
          "context": "optional source sentence",
          "sourceTitle": "Reflex: Visually grounded reactive humanoid control",
          "sourcePage": "1",
          "itemKey": "9NAFYYQ2",
          "sourceApp": "jadense",
          "createdAt": "2026-12-23T06:00:00.000Z",
          "updatedAt": "2026-12-23T06:30:00.000Z",
          "count": 2
        }
      ],
      "analysis": {
        "summary": "可选：句子结构小结",
        "terms": [{ "source": "on the fly", "target": "实时", "kind": "phrase" }],
        "patterns": [{ "template": "In contrast to [A], [B] ...", "usage": "对比表达" }],
        "updatedAt": "2026-12-23T06:30:00.000Z"
      },
      "exampleIds": ["mem:deadbeef"],
      "customKind": false
    }
  ]
}
```

### 字段约定
- **语言代码归一化**：RR 内部使用 Bing 代码，写入或比对 `targetLanguage` 前请映射：
  - `zh-Hans` / `zh` / `zh_cn` → `zh-CN`
  - `zh-Hant` / `zh_tw` → `zh-TW`
  - 其余保持原样（如 `en`、`ja`、`ko`）
- **`normalizedKey` 规则**：
  1. Unicode NFKC 归一化（Rust 可用 `unicode-normalization` 或先做常见全角/破折号归一化）；
  2. 破折号 `[\u{2010}-\u{2015}\u{2212}]` 统一转为 ASCII `-`；
  3. 换行/制表/连续空白折叠为单个空格并 `.trim()`；
  4. 去除首尾常见中英文标点（`"'“”‘’()[]{}<>《》【】.,;:!?，。；：！？、·—–-`）；
  5. 转小写（`.to_lowercase()`）。
- **`id` 计算**（推荐与 Jadense 一致，采用 FNV-1a 32-bit 十六进制 8 位）：
  - 条目 ID：`format!("mem:{:08x}", fnv1a_32(normalized_key))`
  - 义项 ID：`format!("m:{:08x}", fnv1a_32(format!("{target_lang}|{}", cleaned_meaning_lower)))`
  - 注：Jadense 在 JS 侧遍历 UTF-16 code unit；纯 ASCII 词条与 Rust UTF-8 字节完全一致，合并去重均以 `normalizedKey` 为主键，不会因哈希实现微差产生重复条目。
- **`kind` 自动分类**：
  - 空白分词后 `<= 1` 个词元：含汉字且长度 > 10 → `sentence`；含汉字且长度 > 4 → `phrase`；否则 `word`；
  - `2..=5` 个词元且不含 `.!?。！？` → `phrase`；
  - 其余 → `sentence`；
  - 若 `customKind == true`，合并时不得覆盖用户的手动分类。
- **查询计数**：
  - 每次 RR 命中缓存展示旧含义时：`lookupCount += 1` 且 `rrLookupCount += 1` 并更新 `lastSeenAt`；
  - 每次 RR 真实调用翻译成功时：`lookupCount += 1` 且 `rrLookupCount += 1`；若译文文本不同（新 `meaning.id`），**追加新义项到 `meanings` 数组头部，保留所有历史义项**；若相同，则原义项 `count += 1` 并更新 `updatedAt`；
  - `sourceApp` 固定填写 `"rr"`。

---

## 3. 跨进程并发安全（必须遵守）

由于 Zotero（Jadense）和 `rr.exe` 可能同时读写 `memory.json`，每次写入必须执行 **读-合并-原子写**：
1. 写之前重新读取磁盘最新 `memory.json`（文件不存在则从空库开始）；
2. 按 `normalizedKey` 确定性合并：
   - `jadenseLookupCount = max(a, b)`（仅对 RR 本次操作 `+1`）
   - `rrLookupCount = max(a, b)`（仅对 RR 本次操作 `+1`）
   - `lookupCount = max(a.lookupCount, b.lookupCount, jadenseLookupCount + rrLookupCount)`
   - `meanings` 按 `(targetLanguage, trimmed_lowercase_text)` 去重保留多义项，保留较新的 `updatedAt` 与更大的 `count`
   - `analysis` 保留 `updatedAt` 较新者
   - `exampleIds` 取并集去重
3. 先写入同目录临时文件 `memory.json.tmp.<pid>-<ts>`，再使用原子替换（Windows 下 `std::fs::rename` 覆盖前可先使用 `MoveFileExW(..., MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` 或重试几次避免短暂锁冲突）；
4. 同步重新渲染 `划词记忆库.md`（同样写临时文件再原子替换），格式保持三大区块：
   - `## 单词`
   - `## 短语`
   - `## 句子（元学习）`

---

## 4. 建议在 RR 中新增的改动点

参考 `D:\pyhtonproject\Rightright\src\`：
1. **`src/config.rs`**：新增可选配置 `reading_memory_dir: String`（默认 `D:\pyhtonproject\Rightright\reading-memory`）与 `reading_memory_enabled: bool`（默认 `true`）。
2. **`src/memory.rs`**（新建）：实现 `ReadingMemoryStore`、`normalize_key`、`classify_kind`、`to_memory_lang`（`zh-Hans` → `zh-CN`）、`lookup`、`touch_hit`、`record_translation`、`render_markdown`、原子读写与 `merge`。
3. **`src/translate.rs` 或翻译弹窗/窗口（`src/ocrwin.rs` 等）**：
   - 翻译前先查 `memory::lookup(text, target_bing)`：
     - 命中：立即显示历史含义 + 提示 `已记忆 · 第 N 次查询（Jadense X / RR Y）`（不发网络请求），并异步 `touch_hit`；若有多个义项，显示列表供对照。
     - 未命中或用户点「重新翻译」：走原有翻译后端，成功后调用 `record_translation(..., "rr", window_title)` 写入 `memory.json` 和 `划词记忆库.md`。
   - 可选：在弹窗提供「移出记忆」与「打开划词记忆库.md」入口。

---

## 5. 联调验证步骤

1. 在 RR 中查询一个未记录的英文词（如 `eigenvalue`），确认 `D:\pyhtonproject\Rightright\reading-memory\memory.json` 出现 `lookupCount: 1, rrLookupCount: 1, jadenseLookupCount: 0`，且 `划词记忆库.md` 的 `## 单词` 下出现该词。
2. 在 Zotero（Jadense）中划选同一个词翻译，确认**秒开命中**并显示 `第 2 次查询（J:1 / RR:1）`。
3. 在 Zotero 中点击「重新翻译」得到不同译法后，确认 `memory.json` 保留两条 `meanings` 且 `lookupCount: 3, jadenseLookupCount: 2, rrLookupCount: 1`。
4. 在 RR 中再次查该词，确认 RR 能直接读到多义项并将 `rrLookupCount` 变为 `2`、`lookupCount` 变为 `4`。
5. 同时开启 Jadense 与 RR 分别查不同词，确认双方写入后 `memory.json` 均保留彼此新增条目（未发生覆盖丢失）。

---

## 6. Jadense 侧参考实现源码

- 纯逻辑 Schema / 合并 / 渲染：`d:\文件中转站\jadence\jadense-in-zotero-0.6.13\src\chat\reading-memory.ts`
- 宿主原子读写与 AI 句子拆解：`d:\文件中转站\jadence\jadense-in-zotero-0.6.13\src\zotero\reading-memory-store.ts`
- 设置与管理 UI：`d:\文件中转站\jadence\jadense-in-zotero-0.6.13\src\zotero\reading-memory-settings.ts`
- 单元测试：`d:\文件中转站\jadence\jadense-in-zotero-0.6.13\src\chat\reading-memory.test.ts`
