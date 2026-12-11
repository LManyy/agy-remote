//! 零 I/O、零颜色依赖的 TUI 帧结构精确解析器。

use super::TuiError;

/// 生产运行与主测试固定尺寸。
pub const TUI_RUNTIME_GEOMETRY: (usize, usize) = (400, 100);
/// 采样与自动化复核专用尺寸（生产运行不使用）。
pub const TUI_VERIFY_GEOMETRY: (usize, usize) = (320, 80);

/// 仅接受 `400x100` 与 `320x80`，其余尺寸直接报错不兼容。
pub fn is_supported_geometry(cols: usize, rows: usize) -> bool {
  matches!((cols, rows), TUI_RUNTIME_GEOMETRY | TUI_VERIFY_GEOMETRY)
}

/// 终端渲染后的原始二维行快照（纯文本，零颜色依赖）。
#[derive(Debug, Clone)]
pub struct RawScreenSnapshot {
  /// 终端列数。
  pub cols: usize,
  /// 终端行数。
  pub rows: usize,
  /// 硬件光标列坐标（0-based）。
  pub cursor_x: usize,
  /// 硬件光标行坐标（0-based）。
  pub cursor_y: usize,
  /// 长度严格等于 `rows` 的纯文本行数组。
  pub lines: Vec<String>,
}

/// 基于硬件光标坐标判定的 UI 焦点状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiFocusState {
  /// 光标位于单行空输入框首行第 2 列（`cursor_y == top_rule + 1 && cursor_x == 2`）。
  IdleEmpty,
  /// 光标位于输入框区间内但已右移或换行（存在草稿文本）。
  InputDraft,
  /// 光标位于输入框下横线之下（例如 `/usage` 信息面板聚焦）。
  FooterFocused,
  /// 光标落在非预期位置（如历史区或横线上）。
  UnexpectedCursor,
}

/// 经严格几何锚定后的结构化 TUI 帧。
#[derive(Debug, Clone)]
pub struct TuiFrame {
  /// 终端列数。
  pub cols: usize,
  /// 终端行数。
  pub rows: usize,
  /// 硬件光标列坐标。
  pub cursor_x: usize,
  /// 硬件光标行坐标。
  pub cursor_y: usize,
  /// 输入框上边框全宽横线行号。
  pub top_rule: usize,
  /// 输入框下边框全宽横线行号。
  pub bottom_rule: usize,
  /// 可选第三条全宽横线行号（兼容 `/swarm` 状态条底边）。
  pub aux_bottom_rule: Option<usize>,
  /// 历史输出区 `[0 .. top_rule]`。
  pub history_lines: Vec<String>,
  /// 输入框内容区 `[top_rule + 1 .. bottom_rule]`。
  pub input_lines: Vec<String>,
  /// 可选附加状态条区 `[bottom_rule + 1 .. aux_bottom_rule]`。
  pub aux_bar_lines: Vec<String>,
  /// 底部功能与状态区 `[last_rule + 1 .. rows]`。
  pub footer_lines: Vec<String>,
  /// 当前焦点状态。
  pub focus_state: UiFocusState,
}

impl TuiFrame {
  /// 是否处于干净空闲可输入态（无草稿、无展开面板或补全弹层，底部严格 2 行状态区）。
  pub fn is_clean_idle(&self) -> bool {
    self.focus_state == UiFocusState::IdleEmpty && self.footer_lines.len() == 2
  }

  /// 底部区域是否出现斜杠命令无匹配弹层（图 1 场景）。
  pub fn has_no_matches_popup(&self) -> bool {
    self
      .footer_lines
      .iter()
      .any(|line| line.trim() == "No matches")
  }
}

/// 严格按几何尺寸 + 精确 Unicode + 硬件光标解析 TUI 帧。
pub fn parse_tui_frame(snap: &RawScreenSnapshot) -> Result<TuiFrame, TuiError> {
  if !is_supported_geometry(snap.cols, snap.rows) {
    return Err(TuiError::UnsupportedGeometry {
      cols: snap.cols,
      rows: snap.rows,
    });
  }
  if snap.lines.len() != snap.rows {
    return Err(TuiError::UnexpectedLayout(format!(
      "line count {} does not match rows {}",
      snap.lines.len(),
      snap.rows
    )));
  }

  let rules: Vec<usize> = snap
    .lines
    .iter()
    .enumerate()
    .filter(|(_, line)| is_full_width_rule(line, snap.cols))
    .map(|(row, _)| row)
    .collect();

  let mut candidates: Vec<(usize, usize)> = Vec::new();
  for pair in rules.windows(2) {
    let r_top = pair[0];
    let r_bot = pair[1];
    if r_bot <= r_top + 1 {
      continue;
    }
    let first_input_line = &snap.lines[r_top + 1];
    if is_input_prompt_line(first_input_line) {
      candidates.push((r_top, r_bot));
    }
  }

  let (top_rule, bottom_rule) = match candidates.as_slice() {
    // --- 唯一精确命中输入框上下横线 ---
    [(r_top, r_bot)] => (*r_top, *r_bot),
    // --- 未命中任何合法输入框横线对 ---
    [] => return Err(TuiError::InputAnchorNotFound { rules }),
    // --- 命中多组输入框对，拒绝猜测 ---
    _ => return Err(TuiError::AmbiguousInputAnchor { candidates }),
  };

  let trailing_rules: Vec<usize> = rules
    .into_iter()
    .filter(|&row| row > bottom_rule)
    .collect();
  let (aux_bottom_rule, aux_bar_lines, footer_start) = match trailing_rules.as_slice() {
    // --- 标准双横线布局 ---
    [] => (None, Vec::new(), bottom_rule + 1),
    // --- 兼容 Swarm 三横线布局 ---
    [third_rule] => {
      let aux = snap.lines[bottom_rule + 1..*third_rule].to_vec();
      (Some(*third_rule), aux, third_rule + 1)
    }
    // --- 下方出现多条未知全宽横线，报错触发适配 ---
    _ => {
      return Err(TuiError::UnexpectedExtraRules {
        extra_rules: trailing_rules,
      });
    }
  };

  let focus_state = if snap.cursor_y == top_rule + 1
    && snap.cursor_x == 2
    && bottom_rule == top_rule + 2
  {
    UiFocusState::IdleEmpty
  } else if snap.cursor_y > top_rule && snap.cursor_y < bottom_rule {
    UiFocusState::InputDraft
  } else if snap.cursor_y > bottom_rule && snap.cursor_y < snap.rows {
    UiFocusState::FooterFocused
  } else {
    UiFocusState::UnexpectedCursor
  };

  Ok(TuiFrame {
    cols: snap.cols,
    rows: snap.rows,
    cursor_x: snap.cursor_x,
    cursor_y: snap.cursor_y,
    top_rule,
    bottom_rule,
    aux_bottom_rule,
    history_lines: snap.lines[0..top_rule].to_vec(),
    input_lines: snap.lines[top_rule + 1..bottom_rule].to_vec(),
    aux_bar_lines,
    footer_lines: snap.lines[footer_start..snap.rows].to_vec(),
    focus_state,
  })
}

/// 严格判定全宽水平框线：整行字符数等于 `cols` 且全部为 `U+2500 ('─')`。
pub fn is_full_width_rule(line: &str, cols: usize) -> bool {
  let mut count = 0usize;
  for ch in line.chars() {
    if ch != '─' {
      return false;
    }
    count += 1;
  }
  count == cols
}

/// 判定输入框首行提示符：第 0 列为 ASCII `>` 且紧跟行尾或空格。
fn is_input_prompt_line(line: &str) -> bool {
  line == ">" || line.starts_with("> ")
}

#[cfg(test)]
mod tests {
  use super::*;

  fn make_idle_snapshot(cols: usize, rows: usize) -> RawScreenSnapshot {
    let mut lines = vec![String::new(); rows];
    let rule = "─".repeat(cols);
    let r_top = rows - 5;
    let r_bot = rows - 3;
    // 历史轮次 60 列短横线（不得干扰锚定）
    lines[7] = "─".repeat(60);
    lines[8] = "> history prompt".to_string();
    lines[r_top] = rule.clone();
    lines[r_top + 1] = ">".to_string();
    lines[r_bot] = rule;
    lines[r_bot + 1] = "? for shortcuts".to_string();
    lines[r_bot + 2] = "status line".to_string();
    RawScreenSnapshot {
      cols,
      rows,
      cursor_x: 2,
      cursor_y: r_top + 1,
      lines,
    }
  }

  #[test]
  fn p5_u1_frame_anchor_400x100_and_320x80() {
    for (cols, rows) in [TUI_RUNTIME_GEOMETRY, TUI_VERIFY_GEOMETRY] {
      let snap = make_idle_snapshot(cols, rows);
      let frame = parse_tui_frame(&snap).expect("valid geometry should parse");
      assert_eq!(frame.top_rule, rows - 5);
      assert_eq!(frame.bottom_rule, rows - 3);
      assert_eq!(frame.aux_bottom_rule, None);
      assert_eq!(frame.focus_state, UiFocusState::IdleEmpty);
      assert!(frame.is_clean_idle());
      assert!(!frame.has_no_matches_popup());
    }
  }

  #[test]
  fn p5_u2_frame_unsupported_geometry_rejected() {
    for (cols, rows) in [(160, 48), (240, 48), (52, 24)] {
      let snap = RawScreenSnapshot {
        cols,
        rows,
        cursor_x: 2,
        cursor_y: rows - 4,
        lines: vec![String::new(); rows],
      };
      let err = parse_tui_frame(&snap).expect_err("unsupported geometry must fail");
      assert!(matches!(err, TuiError::UnsupportedGeometry { .. }));
    }
  }

  #[test]
  fn p5_u3_frame_swarm_three_rules_and_extra_rules() {
    for (cols, rows) in [TUI_RUNTIME_GEOMETRY, TUI_VERIFY_GEOMETRY] {
      let mut lines = vec![String::new(); rows];
      let rule = "─".repeat(cols);
      let r0 = rows - 7;
      let r1 = rows - 5;
      let r2 = rows - 3;
      lines[r0] = rule.clone();
      lines[r0 + 1] = "> ".to_string();
      lines[r1] = rule.clone();
      lines[r1 + 1] = "  ● Swarm(测试) Done · 3 posts".to_string();
      lines[r2] = rule.clone();
      lines[r2 + 1] = "? for shortcuts".to_string();
      lines[r2 + 2] = "status line".to_string();
      let snap = RawScreenSnapshot {
        cols,
        rows,
        cursor_x: 2,
        cursor_y: r0 + 1,
        lines: lines.clone(),
      };
      let frame = parse_tui_frame(&snap).expect("swarm 3-rule layout should parse");
      assert_eq!(frame.top_rule, r0);
      assert_eq!(frame.bottom_rule, r1);
      assert_eq!(frame.aux_bottom_rule, Some(r2));
      assert_eq!(frame.aux_bar_lines.len(), 1);
      assert!(frame.is_clean_idle());

      // 第四条全宽横线必须报错触发适配
      lines[rows - 1] = rule;
      let bad_snap = RawScreenSnapshot {
        cols,
        rows,
        cursor_x: 2,
        cursor_y: r0 + 1,
        lines,
      };
      let err = parse_tui_frame(&bad_snap).expect_err("4 rules must fail");
      assert!(matches!(err, TuiError::UnexpectedExtraRules { .. }));
    }
  }

  #[test]
  fn p5_u4_frame_no_matches_popup_detected() {
    let mut lines = vec![String::new(); 100];
    let rule = "─".repeat(400);
    lines[92] = rule.clone();
    lines[93] = "> /不存在命令".to_string();
    lines[94] = rule;
    lines[95] = "   No matches".to_string();
    lines[97] = "  ↑/↓ Navigate · enter Select · tab Complete".to_string();
    lines[98] = "esc to cancel".to_string();
    lines[99] = "status line".to_string();
    let snap = RawScreenSnapshot {
      cols: 400,
      rows: 100,
      cursor_x: 12,
      cursor_y: 93,
      lines,
    };
    let frame = parse_tui_frame(&snap).expect("no-matches frame should still anchor");
    assert_eq!(frame.focus_state, UiFocusState::InputDraft);
    assert!(!frame.is_clean_idle());
    assert!(frame.has_no_matches_popup());
  }
}
