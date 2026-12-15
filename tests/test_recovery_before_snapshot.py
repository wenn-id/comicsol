"""Recovery must run before any snapshot that a later publish is based on.

Each test plants a crash-leftover publishing journal: the backup holds the
original bytes while partial new content is already in place. The operation
under test must observe (and publish digests of) the recovered original,
never the partial content that recovery would have rolled back.
"""

import hashlib
import io
import json
import shutil
import tempfile
import unittest
import zipfile
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[1]

from comic_sol_product.engine.comic_sol import atomic_write_json, read_json, sha256_file  # noqa: E402
from comic_sol_product.engine.compose_pages import (  # noqa: E402
    compose_all_pages,
    compose_page,
    compose_project,
    main as compose_main,
)
from comic_sol_product.engine.export_pdf import PdfExportError, export_pdf, guarded_export  # noqa: E402
from comic_sol_product.engine.handoff_archive import export_handoff_archive  # noqa: E402
from comic_sol_product.engine.letter_panels import letter_project  # noqa: E402
from comic_sol_product.engine.page_quality import (  # noqa: E402
    build_page_quality_record,
    migrate_page_quality_record,
    publish_page_quality_record,
    write_page_quality_record,
)
from comic_sol_product.engine.project_io import ProjectTransaction  # noqa: E402
from comic_sol_product.engine.render_report import render_report  # noqa: E402
from tests.test_export_pdf import pdf_frames  # noqa: E402
from tests.test_finalization import valid_page_reviewer_checks  # noqa: E402

FIXTURE = ROOT / "tests/fixtures/valid-one-page"


def plant_journal(project: Path, entries: list[tuple[str, bytes, bytes]]) -> None:
    """Leave a publishing journal; entries are (relative, original, partial)."""
    tx_dir = project / "logs/transactions/1"
    tx_dir.mkdir(parents=True, exist_ok=True)
    targets = []
    for index, (relative, original, partial) in enumerate(entries, start=1):
        name = Path(relative).name
        backup = f"backup-{index:03d}-{name}"
        (tx_dir / backup).write_bytes(original)
        target = project / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(partial)
        targets.append(
            {
                "path": relative,
                "backup": f"logs/transactions/1/{backup}",
                "staged": f"logs/transactions/1/staged-{index:03d}-{name}",
            }
        )
    (tx_dir / "journal.json").write_text(
        json.dumps(
            {
                "schema_version": "1.0",
                "operation": "interrupted",
                "phase": "publishing",
                "targets": targets,
            }
        )
    )


def plant_quarantined_journal(project: Path, relative: str, original: bytes, staged: bytes) -> Path:
    """Leave a quarantined publishing journal for one replacement target."""
    tx_dir = project / "logs/transactions/1"
    tx_dir.mkdir(parents=True, exist_ok=True)
    name = Path(relative).name
    (tx_dir / f"backup-001-{name}").write_bytes(original)
    (tx_dir / "journal.quarantined.json").write_text(
        json.dumps(
            {
                "schema_version": "1.0",
                "operation": "interrupted",
                "phase": "publishing",
                "targets": [
                    {
                        "path": relative,
                        "backup": f"logs/transactions/1/backup-001-{name}",
                        "staged": f"logs/transactions/1/staged-001-{name}",
                        "backup_sha256": hashlib.sha256(original).hexdigest(),
                        "staged_sha256": hashlib.sha256(staged).hexdigest(),
                    }
                ],
            }
        )
    )
    return tx_dir


def png_bytes(color: str, size=(800, 800)) -> bytes:
    buffer = io.BytesIO()
    Image.new("RGB", size, color).save(buffer, format="PNG")
    return buffer.getvalue()


class RecoveryBeforeSnapshotTests(unittest.TestCase):
    def setUp(self):
        self.temporary_directory = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary_directory.name)

    def tearDown(self):
        self.temporary_directory.cleanup()

    def _compose_project(self) -> tuple[Path, dict, dict]:
        project = self.root / "compose"
        for relative in ("plan", "panels/p01-01", "panels/p01-02", "pages"):
            (project / relative).mkdir(parents=True, exist_ok=True)
        storyboard = {
            "schema_version": "1.0",
            "pages": [
                {
                    "number": 1,
                    "layout": "two-horizontal",
                    "panels": [
                        {"id": "p01-01", "rect": {"x": 64, "y": 64, "width": 1472, "height": 1120}},
                        {
                            "id": "p01-02",
                            "rect": {"x": 64, "y": 1216, "width": 1472, "height": 1120},
                        },
                    ],
                }
            ],
        }
        settings = {"page_width": 1600, "page_height": 2400, "page_count": 1}
        (project / "panels/p01-01/lettered.png").write_bytes(png_bytes("red"))
        (project / "panels/p01-02/lettered.png").write_bytes(png_bytes("green"))
        atomic_write_json(project / "plan/storyboard.json", storyboard)
        atomic_write_json(
            project / "project.json",
            {"settings": settings, "artifacts": {}, "project_id": "recovery-test"},
        )
        return project, storyboard, settings

    def _fixture_project(self, *, publish_qa=False) -> Path:
        project = self.root / "project"
        shutil.copytree(FIXTURE, project)
        letter_project(project)
        compose_project(project)
        if publish_qa:
            publish_page_quality_record(
                project,
                1,
                valid_page_reviewer_checks(project, 1),
                reviewer="fixture-reviewer",
                reviewed_at="2026-08-14T01:02:03Z",
            )
            manifest = read_json(project / "project.json")
            manifest["artifacts"] = {
                artifact: {"path": relative, "sha256": sha256_file(project / relative)}
                for artifact, relative in (
                    ("character_bible", "plan/character-bible.json"),
                    ("story_plan", "plan/story-plan.json"),
                    ("storyboard", "plan/storyboard.json"),
                    ("composition_cache", "cache/composition.json"),
                )
            }
            atomic_write_json(project / "project.json", manifest)
        return project

    # -- composition -----------------------------------------------------

    def test_compose_all_recovers_before_reading_sources(self):
        project, _, _ = self._compose_project()
        original = (project / "panels/p01-01/lettered.png").read_bytes()
        plant_journal(
            project,
            [("panels/p01-01/lettered.png", original, png_bytes("blue"))],
        )

        compose_all_pages(project)

        self.assertEqual(original, (project / "panels/p01-01/lettered.png").read_bytes())
        cache = read_json(project / "cache/composition.json")
        self.assertIn(
            f"p01-01:{hashlib.sha256(original).hexdigest()}",
            cache["pages"][0]["ordered_lettered_sha256s"],
        )
        with Image.open(project / "pages/page-001.png") as page:
            self.assertEqual((255, 0, 0), page.getpixel((800, 624)))

    def test_compose_page_recovers_before_reading_sources(self):
        project, storyboard, settings = self._compose_project()
        original = (project / "panels/p01-01/lettered.png").read_bytes()
        plant_journal(
            project,
            [("panels/p01-01/lettered.png", original, png_bytes("blue"))],
        )

        path = compose_page(project, 1, storyboard, settings, {})

        self.assertEqual(original, (project / "panels/p01-01/lettered.png").read_bytes())
        with Image.open(path) as page:
            self.assertEqual((255, 0, 0), page.getpixel((800, 624)))

    def test_compose_cli_single_page_recovers_before_reading_storyboard(self):
        project, _, _ = self._compose_project()
        original = (project / "plan/storyboard.json").read_bytes()
        plant_journal(project, [("plan/storyboard.json", original, b'{"pages": [')])

        self.assertEqual(0, compose_main([str(project), "--page", "1"]))
        self.assertEqual(original, (project / "plan/storyboard.json").read_bytes())
        self.assertTrue((project / "pages/page-001.png").is_file())

    # -- lettering ---------------------------------------------------------

    def test_lettering_recovers_before_reading_clean_panels(self):
        project = self.root / "project"
        shutil.copytree(FIXTURE, project)
        original = (project / "panels/p01-01/clean.png").read_bytes()
        with Image.open(io.BytesIO(original)) as image:
            partial = png_bytes("blue", image.size)
        plant_journal(project, [("panels/p01-01/clean.png", original, partial)])

        letter_project(project)

        self.assertEqual(original, (project / "panels/p01-01/clean.png").read_bytes())
        geometry = read_json(project / "panels/p01-01/lettering.json")
        self.assertEqual(
            hashlib.sha256(original).hexdigest(),
            geometry["bindings"]["clean_sha256"],
        )

    def test_lettering_recovers_before_reading_manifest(self):
        project = self.root / "project"
        shutil.copytree(FIXTURE, project)
        original = (project / "project.json").read_bytes()
        plant_journal(project, [("project.json", original, b'{"settings":')])

        letter_project(project)

        self.assertEqual(original, (project / "project.json").read_bytes())

    # -- export ------------------------------------------------------------

    def test_guarded_export_recovers_before_capturing_pages(self):
        project = self._fixture_project(publish_qa=True)
        original = (project / "pages/page-001.png").read_bytes()
        plant_journal(
            project,
            [("pages/page-001.png", original, png_bytes("red", (1600, 2400)))],
        )

        guarded_export(project)

        self.assertEqual(original, (project / "pages/page-001.png").read_bytes())
        verification = read_json(project / "exports/pdf-verification.json")
        self.assertEqual(
            hashlib.sha256(original).hexdigest(),
            verification["source_pages"][0]["sha256"],
        )

    def test_guarded_export_recovers_before_reading_manifest(self):
        project = self._fixture_project(publish_qa=True)
        original = (project / "project.json").read_bytes()
        plant_journal(project, [("project.json", original, b'{"settings":')])

        guarded_export(project)

        manifest = read_json(project / "project.json")
        self.assertIn("pdf", manifest["artifacts"])

    def test_standalone_export_recovers_before_reading_pages(self):
        project = self.root / "ordered-comic"
        (project / "pages").mkdir(parents=True)
        (project / "exports").mkdir()
        manifest = read_json(ROOT / "templates/manifest.json")
        manifest["project_id"] = "ordered-comic"
        manifest["input"]["source_sha256"] = "a" * 64
        manifest["settings"]["page_count"] = 1
        manifest["settings"]["panel_count"] = 1
        manifest["panels"] = ["p01-01"]
        atomic_write_json(project / "project.json", manifest)
        original = png_bytes("red", (1600, 2400))
        (project / "pages/page-001.png").write_bytes(original)
        plant_journal(
            project,
            [("pages/page-001.png", original, png_bytes("blue", (1600, 2400)))],
        )

        output = export_pdf(project)

        self.assertEqual(original, (project / "pages/page-001.png").read_bytes())
        frames = pdf_frames(output)
        try:
            pixel = frames[0].getpixel((0, 0))
        finally:
            for frame in frames:
                frame.close()
        self.assertGreater(pixel[0], 200)
        self.assertLess(pixel[2], 60)

    def test_guarded_export_does_not_delete_manifest_for_crafted_journal(self):
        # Round 3: a journal supplied with a copied project directory
        # declaring project.json as a create-undo, with no staged file to
        # corroborate it, must not delete the manifest during export.
        project = self._fixture_project(publish_qa=True)
        original = (project / "project.json").read_bytes()
        tx_dir = project / "logs/transactions/1"
        tx_dir.mkdir(parents=True, exist_ok=True)
        (tx_dir / "journal.json").write_text(
            json.dumps(
                {
                    "schema_version": "1.0",
                    "operation": "crafted",
                    "phase": "publishing",
                    "targets": [
                        {
                            "path": "project.json",
                            "backup": None,
                            "staged": "logs/transactions/1/staged-001-project.json",
                            "staged_sha256": hashlib.sha256(original).hexdigest(),
                        }
                    ],
                }
            )
        )
        with self.assertRaises(PdfExportError):
            guarded_export(project)
        self.assertEqual(original, (project / "project.json").read_bytes())

    # -- page quality ------------------------------------------------------

    def test_build_page_quality_record_recovers_before_measuring(self):
        project = self._fixture_project()
        original = (project / "pages/page-001.png").read_bytes()
        plant_journal(
            project,
            [("pages/page-001.png", original, png_bytes("red", (1600, 2400)))],
        )

        record = build_page_quality_record(
            project,
            1,
            valid_page_reviewer_checks(project, 1),
            reviewer="fixture-reviewer",
            reviewed_at="2026-08-14T01:02:03Z",
        )

        self.assertEqual(original, (project / "pages/page-001.png").read_bytes())
        self.assertEqual(hashlib.sha256(original).hexdigest(), record["bindings"]["page_sha256"])

    def test_publish_page_quality_record_recovers_before_measuring(self):
        project = self._fixture_project()
        original = (project / "pages/page-001.png").read_bytes()
        plant_journal(
            project,
            [("pages/page-001.png", original, png_bytes("red", (1600, 2400)))],
        )

        path = publish_page_quality_record(
            project,
            1,
            valid_page_reviewer_checks(project, 1),
            reviewer="fixture-reviewer",
            reviewed_at="2026-08-14T01:02:03Z",
        )

        record = read_json(path)
        self.assertEqual(hashlib.sha256(original).hexdigest(), record["bindings"]["page_sha256"])

    def test_write_page_quality_record_recovers_before_publishing(self):
        project = self.root / "project"
        project.mkdir()
        plant_journal(
            project,
            [("qa/pages/page-001.json", b'{"marker": "old"}\n', b'{"marker": "partial"}\n')],
        )
        record = {"kind": "page-qa", "marker": "new"}

        path = write_page_quality_record(project, 1, record)

        # A later recovery must not roll the just-published record back.
        ProjectTransaction.recover(project)
        self.assertEqual(record, read_json(path))

    def test_migrate_page_quality_record_recovers_before_reading(self):
        project = self._fixture_project(publish_qa=True)
        original = (project / "qa/pages/page-001.json").read_bytes()
        partial = json.loads(original)
        partial["review"]["reviewer"] = "partial-reviewer"
        plant_journal(
            project,
            [
                (
                    "qa/pages/page-001.json",
                    original,
                    (json.dumps(partial, indent=2, sort_keys=True) + "\n").encode(),
                )
            ],
        )

        record = migrate_page_quality_record(project, 1)

        self.assertEqual("fixture-reviewer", record["review"]["reviewer"])
        self.assertEqual(original, (project / "qa/pages/page-001.json").read_bytes())

    # -- sibling lock holders ----------------------------------------------

    def test_render_report_recovers_before_reading_manifest(self):
        project = self._fixture_project()
        original = (project / "project.json").read_bytes()
        partial = json.loads(original)
        partial["title"] = "Partial Title"
        plant_journal(
            project,
            [
                (
                    "project.json",
                    original,
                    (json.dumps(partial, indent=2, sort_keys=True) + "\n").encode(),
                )
            ],
        )

        report = render_report(project)

        self.assertNotIn("Partial Title", report.read_text("utf-8"))
        self.assertNotEqual("Partial Title", read_json(project / "project.json").get("title"))

    def test_handoff_export_does_not_delete_manifest_for_crafted_journal(self):
        # Round 4: the handoff export path (not only guarded PDF export)
        # must preserve the manifest when a supplied journal declares it a
        # create-undo without corroborating staged/evidence files.
        from comic_sol_product.engine.handoff_archive import HandoffArchiveError
        from tests.test_handoff_archive import _prepared_project

        project = _prepared_project(self)
        original = (project / "project.json").read_bytes()
        tx_dir = project / "logs/transactions/1"
        tx_dir.mkdir(parents=True, exist_ok=True)
        (tx_dir / "journal.json").write_text(
            json.dumps(
                {
                    "schema_version": "1.0",
                    "operation": "crafted",
                    "phase": "publishing",
                    "targets": [
                        {
                            "path": "project.json",
                            "backup": None,
                            "staged": "logs/transactions/1/staged-001-project.json",
                            "staged_sha256": hashlib.sha256(original).hexdigest(),
                        }
                    ],
                }
            )
        )
        archive = self.root / "handoff.comic-sol-handoff"
        with self.assertRaises(HandoffArchiveError):
            export_handoff_archive(project, archive)
        self.assertEqual(original, (project / "project.json").read_bytes())
        self.assertFalse(archive.exists())

    def test_single_page_compose_marks_quarantined_journal_writes_resumed(self):
        # Round 4: single-file publication is a write resuming beside a
        # quarantined journal, exactly like transaction entry; re-arming
        # the journal afterwards must not restore the old backup over the
        # newly composed page even when the bytes match the staged digest.
        project, storyboard, settings = self._compose_project()
        path = compose_page(project, 1, storyboard, settings, {})
        composed = path.read_bytes()
        tx_dir = plant_quarantined_journal(project, "pages/page-001.png", b"old-page", composed)

        compose_page(project, 1, storyboard, settings, {})

        self.assertTrue((tx_dir / "writes-resumed").is_file())
        (tx_dir / "journal.quarantined.json").rename(tx_dir / "journal.json")
        with self.assertRaisesRegex(Exception, "writes resumed"):
            ProjectTransaction.recover(project)
        self.assertEqual(composed, path.read_bytes())

    def test_single_file_publishers_mark_quarantined_journals(self):
        # Round 4 sibling sweep: standalone export, explicit-path report,
        # page-quality record, and typography preflight all publish single
        # files without transaction entry, so each must mark quarantined
        # journals writes-resumed before publishing into the project.
        from comic_sol_product.engine.typography import write_typography_preflight

        project = self._fixture_project(publish_qa=True)
        tx_dir = plant_quarantined_journal(
            project, "pages/page-001.png", b"old-page", b"staged-page"
        )
        export_pdf(project)
        self.assertTrue((tx_dir / "writes-resumed").is_file())

        (tx_dir / "writes-resumed").unlink()
        render_report(project, project / "qa/custom-report.md")
        self.assertTrue((tx_dir / "writes-resumed").is_file())

        project = self.root / "quality"
        project.mkdir()
        tx_dir = plant_quarantined_journal(project, "qa/pages/page-001.json", b"old", b"staged")
        write_page_quality_record(project, 1, {"kind": "page-qa", "marker": "new"})
        self.assertTrue((tx_dir / "writes-resumed").is_file())

        project = self.root / "typography"
        (project / "panels/p01-01").mkdir(parents=True)
        tx_dir = plant_quarantined_journal(
            project, "panels/p01-01/typography.json", b"old", b"staged"
        )
        write_typography_preflight(project, "p01-01", {"kind": "preflight"})
        self.assertTrue((tx_dir / "writes-resumed").is_file())

    def test_handoff_archive_recovers_before_collecting_members(self):
        from tests.test_handoff_archive import _prepared_project

        project = _prepared_project(self)
        relative = "plan/storyboard.json"
        original = (project / relative).read_bytes()
        partial = json.loads(original)
        partial["partial_marker"] = True
        plant_journal(
            project,
            [
                (
                    relative,
                    original,
                    (json.dumps(partial, indent=2, sort_keys=True) + "\n").encode(),
                )
            ],
        )
        archive = self.root / "handoff.comic-sol-handoff"

        export_handoff_archive(project, archive)

        self.assertEqual(original, (project / relative).read_bytes())
        with zipfile.ZipFile(archive) as bundle:
            archived = bundle.read(f"project/{relative}")
        self.assertEqual(original, archived)


if __name__ == "__main__":
    unittest.main()
