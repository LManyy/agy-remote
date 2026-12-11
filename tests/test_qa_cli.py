#!/usr/bin/env python3
"""qa CLI 单元测试。"""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

PROJECT_ROOT = Path(__file__).resolve().parent.parent
QA_SCRIPT = PROJECT_ROOT / "scripts" / "qa"


class QaCliTest(unittest.TestCase):
  def setUp(self) -> None:
    self._tmpdir = tempfile.TemporaryDirectory(dir=str(PROJECT_ROOT / ".tmp"))
    self.qa_dir = Path(self._tmpdir.name) / "qa" / "session-1"
    self.qa_dir.mkdir(parents=True, exist_ok=True)
    self.qa_file = self.qa_dir / "qa.json"
    self.initial_doc = {
        "version": 1,
        "session_id": "session-1",
        "rev": 1,
        "chains": [
            {
                "id": "c1",
                "title": "链一",
                "rev": 1,
                "nodes": [
                    {
                        "id": "n1",
                        "role": "U",
                        "content": "旧问题",
                        "submitted": True,
                        "done": True,
                        "created_at": "2026-12-17T20:00:00+08:00",
                    },
                    {
                        "id": "n2",
                        "role": "U",
                        "content": "待回复问题",
                        "submitted": True,
                        "done": False,
                        "created_at": "2026-12-17T20:01:00+08:00",
                    },
                ],
            },
            {
                "id": "c2",
                "title": "链二已完结",
                "rev": 1,
                "nodes": [
                    {
                        "id": "n1",
                        "role": "U",
                        "content": "已完成的问题",
                        "submitted": True,
                        "done": True,
                        "created_at": "2026-12-17T20:00:00+08:00",
                    }
                ],
            },
            {
                "id": "c3",
                "title": "链三等待用户",
                "rev": 1,
                "nodes": [
                    {
                        "id": "n1",
                        "role": "U",
                        "content": "草稿未提交",
                        "submitted": False,
                        "done": False,
                        "created_at": "2026-12-17T20:02:00+08:00",
                    }
                ],
            },
        ],
    }
    self.qa_file.write_text(json.dumps(self.initial_doc, ensure_ascii=False, indent=2), encoding="utf-8")

  def tearDown(self) -> None:
    self._tmpdir.cleanup()

  def _run(self, *args: str, stdin_text: str | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-B", str(QA_SCRIPT), *args],
        input=stdin_text,
        text=True,
        capture_output=True,
        check=False,
    )

  def test_list_filters_done_and_waiting_user(self) -> None:
    proc = self._run("list", str(self.qa_file))
    self.assertEqual(proc.returncode, 0, proc.stderr)
    self.assertIn("[c1] status=pending", proc.stdout)
    self.assertIn("[done: 1 nodes omitted]", proc.stdout)
    self.assertIn("待回复问题", proc.stdout)
    self.assertNotIn("[c2]", proc.stdout)
    self.assertNotIn("[c3]", proc.stdout)
    self.assertIn("omitted: 1 done, 1 waiting_user", proc.stdout)

  def test_show_displays_done_nodes(self) -> None:
    proc = self._run("show", str(self.qa_file), "c1")
    self.assertEqual(proc.returncode, 0, proc.stderr)
    self.assertIn("旧问题", proc.stdout)
    self.assertIn("待回复问题", proc.stdout)

  def test_append_once_and_reject_second_append(self) -> None:
    proc1 = self._run(str(self.qa_file), "c1", "-", stdin_text="第一行回复\n第二行 `code`")
    self.assertEqual(proc1.returncode, 0, proc1.stderr)
    self.assertIn("已向链 c1 追加回复 n3", proc1.stdout)

    # 同一轮不允许再次追加
    proc2 = self._run(str(self.qa_file), "c1", "重复回复")
    self.assertEqual(proc2.returncode, 2)
    self.assertIn("只允许", proc2.stderr)

    # 已完结链不允许追加
    proc3 = self._run(str(self.qa_file), "c2", "回复已完结")
    self.assertEqual(proc3.returncode, 2)

  def test_backup_keeps_latest_three(self) -> None:
    for idx in range(4):
      doc = json.loads(self.qa_file.read_text(encoding="utf-8"))
      doc["chains"][0]["nodes"].append(
          {
              "id": f"u{idx}",
              "role": "U",
              "content": f"追问 {idx}",
              "submitted": True,
              "done": False,
              "created_at": "2026-12-17T20:10:00+08:00",
          }
      )
      self.qa_file.write_text(json.dumps(doc, ensure_ascii=False, indent=2), encoding="utf-8")
      proc = self._run(str(self.qa_file), "c1", f"回复 {idx}")
      self.assertEqual(proc.returncode, 0, proc.stderr)

    backups = list((self.qa_dir / "backups").glob("*.json"))
    self.assertEqual(len(backups), 3)

  def test_batch_strict_json_and_atomic_rollback(self) -> None:
    # 先把 c3 也改为 pending
    doc = json.loads(self.qa_file.read_text(encoding="utf-8"))
    doc["chains"][2]["nodes"][0]["submitted"] = True
    self.qa_file.write_text(json.dumps(doc, ensure_ascii=False, indent=2), encoding="utf-8")

    # 非法 JSON 拒绝
    bad_json = self._run("batch", str(self.qa_file), "-", stdin_text="{invalid")
    self.assertEqual(bad_json.returncode, 1)

    # 包含已完结链 c2 时整批拒绝且 c1 不被写入
    partial_fail = self._run(
        "batch",
        str(self.qa_file),
        "-",
        stdin_text=json.dumps({"c1": "回复1", "c2": "非法回复"}, ensure_ascii=False),
    )
    self.assertEqual(partial_fail.returncode, 2)
    after_fail = json.loads(self.qa_file.read_text(encoding="utf-8"))
    self.assertEqual(len(after_fail["chains"][0]["nodes"]), 2)

    # 合法批量写入 c1 和 c3
    ok = self._run(
        "batch",
        str(self.qa_file),
        "-",
        stdin_text=json.dumps({"c1": "批量回复1", "c3": "批量回复3"}, ensure_ascii=False),
    )
    self.assertEqual(ok.returncode, 0, ok.stderr)
    after_ok = json.loads(self.qa_file.read_text(encoding="utf-8"))
    self.assertEqual(after_ok["chains"][0]["nodes"][-1]["content"], "批量回复1")
    self.assertEqual(after_ok["chains"][2]["nodes"][-1]["content"], "批量回复3")


if __name__ == "__main__":
  unittest.main()
