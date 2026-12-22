---
paths:
  - "harper-core/**"
---

# 检查规则

动手前读根目录 `AGENTS.md` 的 “On Writing New Rules”、“Workflow for Writing Weir Rules”、“Writing or Enhancing Rules in Rust” 和 “Rust Coding & Zero-Allocation Guidelines”。

- 新规则至少 15 个测试，覆盖误报和漏报，跑 `just test-rust` 并检查快照变化。
- 写之前用 `harper-cli lint` 确认现有规则没有覆盖。
- 新规则登记到 `harper-core/default_config.json`。
- 检查器每次按键都运行，热路径不做多余的堆分配。
