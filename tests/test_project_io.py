import base64
import hashlib
import json
import os
import errno
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from comic_sol_product.engine import project_io
from comic_sol_product.engine.project_io import contained_project_path
from tests.support import make_symlink


class SourceValidationTests(unittest.TestCase):
    def test_accepts_valid_utf8_at_source_byte_limit(self):
        source = b"a" * project_io.MAX_SOURCE_BYTES

        self.assertEqual(source.decode("utf-8"), project_io.validate_source_bytes(source))

    def test_rejects_source_one_byte_over_limit(self):
        source = b"a" * (project_io.MAX_SOURCE_BYTES + 1)

        with self.assertRaisesRegex(ValueError, "at most 200 KiB"):
            project_io.validate_source_bytes(source)

    def test_rejects_invalid_utf8(self):
        with self.assertRaisesRegex(ValueError, "valid UTF-8"):
            project_io.validate_source_bytes(b"\xff")

    def test_suffix_allowlist_accepts_txt_and_md(self):
        for suffix in (".txt", ".md"):
            with self.subTest(suffix=suffix):
                self.assertEqual("source", project_io.validate_source_bytes(b"source", suffix))

    def test_suffix_allowlist_rejects_other_suffixes(self):
        for suffix in (".html", ".png", ""):
            with self.subTest(suffix=suffix):
                with self.assertRaisesRegex(ValueError, r"\.txt or \.md"):
                    project_io.validate_source_bytes(b"source", suffix)


class ContainedProjectPathTests(unittest.TestCase):
    def setUp(self):
        self.temporary_directory = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary_directory.name)
        self.project = self.root / "project"
        self.project.mkdir()

    def tearDown(self):
        self.temporary_directory.cleanup()

    def test_rejects_nul_in_normalized_and_contained_paths(self):
        with self.assertRaisesRegex(ValueError, "normalized relative project path"):
            project_io.normalized_project_relative_path("plan/a\x00b")
        with self.assertRaisesRegex(ValueError, "relative project path"):
            contained_project_path(self.project, "plan/a\x00b")

    def test_portable_paths_enforce_windows_utf16_component_limit(self):
        valid = (
            "a" * 255,
            "\U0001f600" * 127 + "a",
        )
        invalid = (
            "a" * 256,
            "\U0001f600" * 128,
            "\ud800",
        )

        for component in valid:
            with self.subTest(valid_utf16_units=len(component.encode("utf-16-le")) // 2):
                self.assertEqual(
                    f"logs/{component}",
                    project_io.normalized_portable_project_relative_path(f"logs/{component}"),
                )
        for component in invalid:
            with self.subTest(invalid_component=repr(component)):
                with self.assertRaisesRegex(ValueError, "portable.*Windows|Windows.*portable"):
                    project_io.normalized_portable_project_relative_path(f"logs/{component}")

    def test_rejects_absolute_traversal_and_windows_drive_paths(self):
        for bad in (
            "../outside.png",
            "/tmp/outside.png",
            "C:/outside.png",
            "C:outside.png",
            r"\\server\share\file.png",
            "//server/share/file.png",
        ):
            with self.subTest(path=bad):
                with self.assertRaisesRegex(ValueError, "relative project path"):
                    contained_project_path(self.project, bad)

    def test_nonexistent_contained_target_obeys_must_exist(self):
        # contained_project_path returns a resolved path, and the temp root is
        # itself a symlink on macOS (/var -> /private/var).
        expected = self.project.resolve() / "panels/new.png"
        self.assertEqual(expected, contained_project_path(self.project, "panels/new.png"))
        with self.assertRaises(FileNotFoundError):
            contained_project_path(self.project, "panels/new.png", must_exist=True)

    def test_rejects_sibling_prefix_escape(self):
        sibling = self.root / "project-other"
        sibling.mkdir()
        with self.assertRaisesRegex(ValueError, "relative project path"):
            contained_project_path(self.project, "../project-other/outside.png")

    def test_rejects_symlink_to_external_file(self):
        outside = self.root / "outside.png"
        outside.write_bytes(b"outside")
        link = self.project / "linked.png"
        make_symlink(self, link, outside)
        with self.assertRaisesRegex(ValueError, "escapes|symlinks"):
            contained_project_path(self.project, "linked.png", must_exist=True)

    def test_rejects_internal_directory_symlink_escape(self):
        outside = self.root / "outside"
        outside.mkdir()
        link = self.project / "panels"
        make_symlink(self, link, outside, directory=True)
        with self.assertRaisesRegex(ValueError, "escapes|symlinks"):
            contained_project_path(self.project, "panels/image.png")

    def test_rejects_directory_link_to_another_path_inside_project(self):
        target = self.project / "real-panels"
        target.mkdir()
        link = self.project / "panels"
        make_symlink(self, link, target, directory=True)
        with self.assertRaisesRegex(ValueError, "symlinks|reparse"):
            contained_project_path(self.project, "panels/image.png")

    @unittest.skipUnless(
        os.name == "nt", "Windows junction/reparse behavior requires native Windows"
    )
    def test_rejects_windows_directory_junction_escape(self):
        outside = self.root / "outside-junction-target"
        outside.mkdir()
        junction = self.project / "junction"
        result = subprocess.run(
            ["cmd", "/c", "mklink", "/J", os.fspath(junction), os.fspath(outside)],
            capture_output=True,
            text=True,
        )
        if result.returncode:
            self.skipTest(f"junction creation unavailable: {result.stderr.strip()}")
        with self.assertRaisesRegex(ValueError, "escapes|symlinks"):
            contained_project_path(self.project, "junction/image.png")

    def test_returns_resolved_contained_path(self):
        nested = self.project / "panels/image.png"
        nested.parent.mkdir()
        nested.write_bytes(b"image")
        self.assertEqual(
            nested.resolve(),
            contained_project_path(self.project, "panels/image.png", must_exist=True),
        )

    def test_read_contained_bytes_rejects_final_symlink(self):
        outside = self.root / "outside.txt"
        outside.write_bytes(b"outside")
        link = self.project / "linked.txt"
        make_symlink(self, link, outside)
        with self.assertRaisesRegex(ValueError, "symlink|escapes"):
            project_io.read_contained_bytes(self.project, "linked.txt")

    def test_open_path_nofollow_rejects_intermediate_symlink(self):
        outside = self.root / "outside-dir"
        outside.mkdir()
        (outside / "value.txt").write_text("outside", encoding="utf-8")
        link = self.project / "linked-dir"
        make_symlink(self, link, outside, directory=True)
        with self.assertRaises((OSError, ValueError)):
            project_io.open_path_nofollow(link / "value.txt")

    @unittest.skipUnless(sys.platform == "darwin", "macOS alias behavior requires macOS")
    def test_open_path_nofollow_allows_macos_var_alias_only(self):
        with tempfile.TemporaryDirectory(dir="/var/tmp", prefix="comic-sol-") as temporary:
            target = Path(temporary) / "value.txt"
            target.write_bytes(b"var-alias")
            with project_io.open_path_nofollow(target) as stream:
                self.assertEqual(b"var-alias", stream.read())

    @unittest.skipUnless(os.name == "posix", "macOS alias behavior requires POSIX")
    def test_open_path_nofollow_handles_deep_macos_temp_path(self):
        with tempfile.TemporaryDirectory() as temporary:
            nested = Path(temporary) / "output" / "project" / "panels" / "p01-01"
            nested.mkdir(parents=True)
            target = nested / "lettered.png"
            target.write_bytes(b"deep-temp")
            with mock.patch.object(sys, "platform", "darwin"):
                with project_io.open_path_nofollow(target) as stream:
                    self.assertEqual(b"deep-temp", stream.read())

    def test_open_path_nofollow_honors_write_and_readwrite_flags(self):
        target = (self.project / "mode.bin").resolve()
        with project_io.open_path_nofollow(
            target, flags=os.O_WRONLY | os.O_CREAT, mode=0o600
        ) as stream:
            stream.write(b"write")
        with project_io.open_path_nofollow(target, flags=os.O_RDWR) as stream:
            self.assertEqual(b"write", stream.read())
            stream.seek(0)
            stream.write(b"W")

    def test_empty_lock_metadata_reraises_nonretryable_error(self):
        (self.project / ".comic-sol.lock").write_bytes(b"")
        error = OSError(errno.EINVAL, "invalid lock")
        with mock.patch.object(project_io.ProjectLock, "_lock", side_effect=error):
            with self.assertRaises(OSError) as raised:
                with project_io.ProjectLock(self.project, timeout=0.01):
                    pass
        self.assertEqual(errno.EINVAL, raised.exception.errno)

    def test_project_lock_uses_msvcrt_when_sys_platform_is_win32(self):
        handle = mock.Mock()
        msvcrt = mock.Mock()
        msvcrt.LK_NBLCK = 1
        msvcrt.LK_UNLCK = 2

        with (
            mock.patch.object(sys, "platform", "win32"),
            mock.patch.dict(sys.modules, {"msvcrt": msvcrt}),
        ):
            project_io.ProjectLock._lock(handle)
            project_io.ProjectLock._unlock(handle)

        self.assertEqual(
            [
                mock.call(handle.fileno(), msvcrt.LK_NBLCK, 1),
                mock.call(handle.fileno(), msvcrt.LK_UNLCK, 1),
            ],
            msvcrt.locking.call_args_list,
        )
        self.assertEqual(
            [mock.call(project_io._LOCK_BYTE_OFFSET)] * 2,
            handle.seek.call_args_list,
        )

    def test_read_only_lock_rejects_link_when_nofollow_is_unavailable(self):
        (self.project / ".comic-sol.lock").write_bytes(b"holder\n")
        with (
            mock.patch.object(project_io, "_HAS_NOFOLLOW", False),
            mock.patch.object(
                Path,
                "is_symlink",
                lambda path: path.name == ".comic-sol.lock",
            ),
        ):
            with self.assertRaisesRegex(ValueError, "symlink|reparse"):
                with project_io.ProjectLock(self.project, timeout=0, read_only=True):
                    pass


class DurableWriteTests(unittest.TestCase):
    def test_orders_write_flush_file_fsync_replace_and_directory_fsync(self):
        events = []

        class Handle:
            name = "/temporary/output.tmp"

            def __enter__(self):
                return self

            def __exit__(self, *args):
                return None

            def write(self, payload):
                events.append(("write", payload))

            def flush(self):
                events.append(("flush",))

            def fileno(self):
                return 17

        destination = Path("/destination/output.bin")
        with (
            mock.patch.object(project_io.tempfile, "NamedTemporaryFile", return_value=Handle()),
            mock.patch.object(
                project_io.os,
                "fsync",
                side_effect=lambda fd: events.append(("fsync", fd)),
            ),
            mock.patch.object(
                project_io.os,
                "replace",
                side_effect=lambda source, target: events.append(("replace", Path(source), target)),
            ),
            mock.patch.object(
                project_io,
                "fsync_directory",
                side_effect=lambda path: events.append(("directory fsync", path)),
            ),
            mock.patch.object(Path, "mkdir"),
        ):
            project_io.durable_atomic_write(destination, b"payload")

        self.assertEqual(
            [
                ("write", b"payload"),
                ("flush",),
                ("fsync", 17),
                ("replace", Path("/temporary/output.tmp"), destination),
                ("directory fsync", destination.parent),
            ],
            events,
        )

    def test_replace_failure_cleans_temporary_and_preserves_destination(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            destination = directory / "artifact.bin"
            destination.write_bytes(b"original")
            with mock.patch.object(project_io.os, "replace", side_effect=OSError("replace failed")):
                with self.assertRaisesRegex(OSError, "replace failed"):
                    project_io.durable_atomic_write(destination, b"replacement")
            self.assertEqual(b"original", destination.read_bytes())
            self.assertEqual([destination], list(directory.iterdir()))

    def test_external_write_replace_failure_cleans_temporary_and_preserves_destination(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            project = root / "project"
            project.mkdir()
            destination = root / "report.json"
            destination.write_bytes(b"original")

            with mock.patch.object(project_io.os, "replace", side_effect=OSError("replace failed")):
                with self.assertRaisesRegex(OSError, "replace failed"):
                    project_io.durable_external_write(
                        destination, b"replacement", project_dir=project
                    )

            self.assertEqual(b"original", destination.read_bytes())
            self.assertEqual({project, destination}, set(root.iterdir()))


class ContainedReplacementTests(unittest.TestCase):
    def test_replace_contained_failure_preserves_source_and_destination(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "staged.bin"
            destination = root / "report.bin"
            source.write_bytes(b"replacement")
            destination.write_bytes(b"original")

            with mock.patch.object(project_io.os, "replace", side_effect=OSError("replace failed")):
                with self.assertRaisesRegex(OSError, "replace failed"):
                    project_io.replace_contained(root, "staged.bin", "report.bin")

            self.assertEqual(b"replacement", source.read_bytes())
            self.assertEqual(b"original", destination.read_bytes())


class DirectoryPublicationTests(unittest.TestCase):
    def test_atomically_moves_source_to_an_absent_destination(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "staging"
            destination = root / "project"
            source.mkdir()
            (source / "complete.txt").write_bytes(b"complete")

            project_io.publish_directory_noreplace(source, destination)

            self.assertFalse(source.exists())
            self.assertEqual(b"complete", (destination / "complete.txt").read_bytes())

    def test_existing_destinations_are_never_replaced(self):
        for populated in (False, True):
            with self.subTest(populated=populated), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                source = root / "staging"
                destination = root / "project"
                source.mkdir()
                destination.mkdir()
                (source / "new.txt").write_bytes(b"new")
                if populated:
                    (destination / "original.txt").write_bytes(b"original")

                with self.assertRaises(FileExistsError):
                    project_io.publish_directory_noreplace(source, destination)

                self.assertEqual(b"new", (source / "new.txt").read_bytes())
                self.assertTrue(destination.is_dir())
                if populated:
                    self.assertEqual(
                        b"original",
                        (destination / "original.txt").read_bytes(),
                    )
                else:
                    self.assertEqual([], list(destination.iterdir()))

    def test_publish_failure_leaves_source_and_unrelated_entries_untouched(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "staging"
            destination = root / "project"
            unrelated = root / "unrelated.txt"
            source.mkdir()
            (source / "new.txt").write_bytes(b"new")
            unrelated.write_bytes(b"unrelated")

            with mock.patch.object(
                project_io,
                "_atomic_rename_noreplace",
                side_effect=OSError("injected publication failure"),
            ):
                with self.assertRaisesRegex(OSError, "publication failure"):
                    project_io.publish_directory_noreplace(source, destination)

            self.assertEqual(b"new", (source / "new.txt").read_bytes())
            self.assertFalse(destination.exists())
            self.assertEqual(b"unrelated", unrelated.read_bytes())

    def test_publication_restores_a_substituted_source_entry(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "staging"
            displaced_owned = root / "displaced-owned"
            destination = root / "project"
            source.mkdir()
            (source / "complete.txt").write_bytes(b"complete")
            metadata = source.stat(follow_symlinks=False)
            expected_identity = (metadata.st_dev, metadata.st_ino)
            real_rename = project_io._atomic_rename_noreplace
            swapped = False

            def substitute_before_publication(current_source, current_destination):
                nonlocal swapped
                if not swapped and Path(current_source) == source:
                    swapped = True
                    os.rename(source, displaced_owned)
                    source.mkdir()
                    (source / "unrelated.txt").write_bytes(b"unrelated")
                return real_rename(current_source, current_destination)

            with mock.patch.object(
                project_io,
                "_atomic_rename_noreplace",
                side_effect=substitute_before_publication,
            ):
                with self.assertRaisesRegex(RuntimeError, "identity changed during publication"):
                    project_io.publish_directory_noreplace(
                        source,
                        destination,
                        expected_identity=expected_identity,
                    )

            self.assertFalse(destination.exists())
            self.assertEqual(b"unrelated", (source / "unrelated.txt").read_bytes())
            self.assertEqual(b"complete", (displaced_owned / "complete.txt").read_bytes())

    def test_fsync_directory_tree_flushes_children_before_root(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "staging"
            nested = root / "references/characters"
            nested.mkdir(parents=True)
            flushed = []
            posix_os = mock.Mock(wraps=os)
            posix_os.name = "posix"

            with (
                mock.patch.object(project_io, "os", posix_os),
                mock.patch.object(
                    project_io,
                    "fsync_directory",
                    side_effect=lambda path: flushed.append(Path(path)),
                ),
            ):
                project_io.fsync_directory_tree(root)

            self.assertEqual(root, flushed[-1])
            self.assertEqual({root, root / "references", nested}, set(flushed))

    def test_cleanup_quarantines_owned_tree_before_deletion(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            staging = root / ".comic-sol-init-owned.tmp"
            staging.mkdir()
            (staging / "partial.txt").write_bytes(b"partial")
            metadata = staging.stat(follow_symlinks=False)

            removed = project_io.cleanup_owned_directory(
                staging,
                (metadata.st_dev, metadata.st_ino),
            )

            self.assertTrue(removed)
            self.assertFalse(staging.exists())
            self.assertEqual([], list(root.iterdir()))

    def test_cleanup_restores_a_substituted_unrelated_directory(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            staging = root / ".comic-sol-init-owned.tmp"
            moved_owned = root / "moved-owned"
            staging.mkdir()
            (staging / "partial.txt").write_bytes(b"partial")
            metadata = staging.stat(follow_symlinks=False)
            real_rename = project_io._atomic_rename_noreplace
            swapped = False

            def substitute_before_quarantine(source, destination):
                nonlocal swapped
                if not swapped and Path(source) == staging:
                    swapped = True
                    os.rename(staging, moved_owned)
                    staging.mkdir()
                    (staging / "unrelated.txt").write_bytes(b"unrelated")
                return real_rename(source, destination)

            with mock.patch.object(
                project_io,
                "_atomic_rename_noreplace",
                side_effect=substitute_before_quarantine,
            ):
                removed = project_io.cleanup_owned_directory(
                    staging,
                    (metadata.st_dev, metadata.st_ino),
                )

            self.assertFalse(removed)
            self.assertEqual(b"unrelated", (staging / "unrelated.txt").read_bytes())
            self.assertEqual(b"partial", (moved_owned / "partial.txt").read_bytes())
            self.assertEqual([], list(root.glob(".comic-sol-cleanup-*.tmp")))

    def test_file_rollback_restores_a_substituted_unrelated_entry(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            published = root / "archive.comic-sol-handoff"
            moved_owned = root / "moved-owned.comic-sol-handoff"
            published.write_bytes(b"owned archive")
            metadata = published.stat(follow_symlinks=False)
            real_rename = project_io._atomic_rename_noreplace
            swapped = False

            def substitute_before_quarantine(source, destination):
                nonlocal swapped
                if not swapped and Path(source) == published:
                    swapped = True
                    os.rename(published, moved_owned)
                    published.write_bytes(b"unrelated replacement")
                return real_rename(source, destination)

            with mock.patch.object(
                project_io,
                "_atomic_rename_noreplace",
                side_effect=substitute_before_quarantine,
            ):
                quarantine = project_io.quarantine_owned_file(
                    published,
                    (metadata.st_dev, metadata.st_ino),
                )

            self.assertIsNone(quarantine)
            self.assertEqual(b"unrelated replacement", published.read_bytes())
            self.assertEqual(b"owned archive", moved_owned.read_bytes())
            self.assertEqual([], list(root.glob(".comic-sol-rollback-*.tmp")))

    def test_windows_uses_rename_without_replace_semantics(self):
        source = Path("staging")
        destination = Path("project")
        with (
            mock.patch.object(project_io.os, "name", "nt"),
            mock.patch.object(project_io.os, "rename") as rename,
        ):
            project_io._atomic_rename_noreplace(source, destination)
        rename.assert_called_once_with(source, destination)

    def test_darwin_uses_exclusive_native_rename(self):
        import ctypes

        native_rename = mock.Mock(return_value=0)
        library = mock.Mock(renameatx_np=native_rename)
        source = Path("staging")
        destination = Path("project")
        posix_os = mock.Mock(wraps=os)
        posix_os.name = "posix"
        with (
            mock.patch.object(project_io, "os", posix_os),
            mock.patch.object(project_io.sys, "platform", "darwin"),
            mock.patch.object(ctypes, "CDLL", return_value=library),
        ):
            project_io._atomic_rename_noreplace(source, destination)

        native_rename.assert_called_once_with(
            -2,
            os.fsencode(source),
            -2,
            os.fsencode(destination),
            0x4,
        )

    def test_native_rename_errors_and_unsupported_posix_fail_closed(self):
        import ctypes

        native_rename = mock.Mock(return_value=-1)
        library = mock.Mock(renameat2=native_rename)
        posix_os = mock.Mock(wraps=os)
        posix_os.name = "posix"
        with (
            mock.patch.object(project_io, "os", posix_os),
            mock.patch.object(project_io.sys, "platform", "linux"),
            mock.patch.object(ctypes, "CDLL", return_value=library),
            mock.patch.object(ctypes, "get_errno", return_value=errno.EIO),
        ):
            with self.assertRaises(OSError) as raised:
                project_io._atomic_rename_noreplace(Path("staging"), Path("project"))
        self.assertEqual(errno.EIO, raised.exception.errno)

        with (
            mock.patch.object(project_io, "os", posix_os),
            mock.patch.object(project_io.sys, "platform", "freebsd"),
            mock.patch.object(ctypes, "CDLL", return_value=mock.Mock()),
        ):
            with self.assertRaises(OSError) as unsupported:
                project_io._atomic_rename_noreplace(Path("staging"), Path("project"))
        self.assertEqual(errno.ENOTSUP, unsupported.exception.errno)

    def test_publication_rejects_cross_parent_and_non_directory_sources(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source_parent = root / "source-parent"
            destination_parent = root / "destination-parent"
            source_parent.mkdir()
            destination_parent.mkdir()
            source = source_parent / "staging"
            source.mkdir()
            with self.assertRaisesRegex(ValueError, "share one parent"):
                project_io.publish_directory_noreplace(
                    source,
                    destination_parent / "project",
                )

            regular_file = source_parent / "staging-file"
            regular_file.write_bytes(b"not a directory")
            with self.assertRaisesRegex(ValueError, "must be a directory"):
                project_io.publish_directory_noreplace(
                    regular_file,
                    source_parent / "project",
                )


class ProjectTransactionTests(unittest.TestCase):
    def setUp(self):
        self.temporary_directory = tempfile.TemporaryDirectory()
        self.project = Path(self.temporary_directory.name) / "project"
        (self.project / "pages").mkdir(parents=True)
        (self.project / "logs").mkdir()
        (self.project / "pages/page-001.png").write_bytes(b"old-one")
        (self.project / "pages/page-002.png").write_bytes(b"old-two")

    def tearDown(self):
        self.temporary_directory.cleanup()

    def test_second_publish_failure_restores_prior_set(self):
        real_replace = project_io.os.replace
        calls = 0

        def fail_second_staged_replace(source, destination, **kwargs):
            nonlocal calls
            source_path = Path(source)
            if source_path.name.startswith("staged-"):
                calls += 1
                if calls == 2:
                    raise OSError("injected second publish failure")
            return real_replace(source, destination, **kwargs)

        with self.assertRaisesRegex(OSError, "injected second publish failure"):
            with mock.patch.object(
                project_io.os, "replace", side_effect=fail_second_staged_replace
            ):
                with project_io.ProjectTransaction(self.project, "composition") as transaction:
                    transaction.stage_bytes("pages/page-001.png", b"new-one")
                    transaction.stage_bytes("pages/page-002.png", b"new-two")
                    transaction.commit()

        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())
        self.assertEqual(b"old-two", (self.project / "pages/page-002.png").read_bytes())

    def test_recover_removes_interrupted_staging_transaction(self):
        transaction = project_io.ProjectTransaction(self.project, "composition")
        transaction.__enter__()
        try:
            transaction.stage_bytes("pages/page-001.png", b"staged-one")
            transaction_dir = transaction._dir
            self.assertIsNotNone(transaction_dir)
        finally:
            if transaction._lock is not None:
                transaction._lock.__exit__(None, None, None)
                transaction._lock = None

        project_io.ProjectTransaction.recover(self.project)

        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())
        self.assertFalse(transaction_dir.exists())
        self.assertEqual([], list((self.project / "logs/transactions").iterdir()))

    def test_enter_does_not_clean_up_a_preexisting_transaction_directory(self):
        transaction_dir = self.project / "logs/transactions/1"
        transaction_dir.mkdir(parents=True)
        marker = transaction_dir / "unrelated.txt"
        marker.write_bytes(b"keep")
        transaction = project_io.ProjectTransaction(self.project, "composition")

        with mock.patch.object(project_io, "_find_transaction_dir", return_value=1):
            with self.assertRaises(FileExistsError):
                transaction.__enter__()

        self.assertEqual(b"keep", marker.read_bytes())
        self.assertIsNone(transaction._dir)

    def test_cleanup_does_not_follow_symlink_transaction_directory(self):
        outside = self.project.parent / "outside"
        outside.mkdir()
        marker = outside / "keep.txt"
        marker.write_bytes(b"keep")
        transaction_dir = self.project / "logs/transactions/1"
        transaction_dir.parent.mkdir(parents=True, exist_ok=True)
        make_symlink(self, transaction_dir, outside, directory=True)

        transaction = project_io.ProjectTransaction(self.project, "composition")
        transaction._dir = transaction_dir
        transaction._cleanup()

        is_reparse_point = bool(
            getattr(transaction_dir.lstat(), "st_file_attributes", 0) & project_io._REPARSE_POINT
        )
        self.assertTrue(transaction_dir.is_symlink() or is_reparse_point)
        self.assertEqual(b"keep", marker.read_bytes())

    def test_recover_removes_empty_journal_less_transaction_directory(self):
        transaction_dir = self.project / "logs/transactions/3"
        transaction_dir.mkdir(parents=True)

        project_io.ProjectTransaction.recover(self.project)

        self.assertFalse(transaction_dir.exists())

    def _write_unpublished_journal_temp_file(self, transaction_dir: Path) -> Path:
        """Leave the temporary filename used while publishing the initial journal."""
        with tempfile.NamedTemporaryFile(
            "wb",
            dir=transaction_dir,
            prefix=".journal.json.",
            suffix=".tmp",
            delete=False,
        ) as handle:
            handle.write(b'{"phase":"staging"')
        return Path(handle.name)

    def test_recover_removes_unpublished_journal_temp_file(self):
        transaction_dir = self.project / "logs/transactions/3"
        transaction_dir.mkdir(parents=True)
        temporary = self._write_unpublished_journal_temp_file(transaction_dir)

        project_io.ProjectTransaction.recover(self.project)

        self.assertFalse(temporary.exists())
        self.assertFalse(transaction_dir.exists())

    def test_recover_preserves_journal_temp_when_unrecognized_data_is_present(self):
        transaction_dir = self.project / "logs/transactions/3"
        transaction_dir.mkdir(parents=True)
        temporary = self._write_unpublished_journal_temp_file(transaction_dir)
        marker = transaction_dir / "unrecognized.bin"
        marker.write_bytes(b"keep")

        project_io.ProjectTransaction.recover(self.project)

        self.assertEqual(b'{"phase":"staging"', temporary.read_bytes())
        self.assertEqual(b"keep", marker.read_bytes())
        self.assertTrue(transaction_dir.is_dir())

    def test_recover_stops_at_first_unrecognized_child(self):
        transaction_dir = self.project / "logs/transactions/3"
        transaction_dir.mkdir(parents=True)
        temporary = self._write_unpublished_journal_temp_file(transaction_dir)
        marker = transaction_dir / "unrecognized.bin"
        marker.write_bytes(b"keep")
        original_iterdir = Path.iterdir

        def bounded_iterdir(path):
            if path == transaction_dir:

                def children():
                    yield temporary
                    yield marker
                    raise AssertionError("scan continued after an unrecognized child")

                return children()
            return original_iterdir(path)

        with mock.patch.object(Path, "iterdir", new=bounded_iterdir):
            project_io.ProjectTransaction.recover(self.project)

        self.assertTrue(temporary.is_file())
        self.assertEqual(b"keep", marker.read_bytes())

    def test_recover_preserves_symlink_with_journal_temp_name(self):
        transaction_dir = self.project / "logs/transactions/3"
        transaction_dir.mkdir(parents=True)
        outside = self.project.parent / "outside.bin"
        outside.write_bytes(b"keep")
        temporary = transaction_dir / ".journal.json.abcd1234.tmp"
        try:
            temporary.symlink_to(outside)
        except (OSError, NotImplementedError):
            if os.name != "nt":
                raise
            self.skipTest("creating file symlinks requires Windows privileges")

        project_io.ProjectTransaction.recover(self.project)

        self.assertTrue(temporary.is_symlink())
        self.assertEqual(b"keep", outside.read_bytes())

    def test_recover_preserves_journal_backup_name_without_temp_token(self):
        transaction_dir = self.project / "logs/transactions/3"
        transaction_dir.mkdir(parents=True)
        marker = transaction_dir / ".journal.json.backup.tmp"
        marker.write_bytes(b"keep")

        project_io.ProjectTransaction.recover(self.project)

        self.assertEqual(b"keep", marker.read_bytes())
        self.assertTrue(transaction_dir.is_dir())

    def test_recover_preserves_nonempty_journal_less_transaction_directory(self):
        transaction_dir = self.project / "logs/transactions/3"
        transaction_dir.mkdir(parents=True)
        marker = transaction_dir / "unrecognized.bin"
        marker.write_bytes(b"keep")

        project_io.ProjectTransaction.recover(self.project)

        self.assertEqual(b"keep", marker.read_bytes())
        self.assertTrue(transaction_dir.is_dir())

    def test_recover_preserves_symlink_transaction_directory_without_journal(self):
        outside = self.project.parent / "outside"
        outside.mkdir()
        marker = outside / "keep.txt"
        marker.write_bytes(b"keep")
        transaction_dir = self.project / "logs/transactions/3"
        transaction_dir.parent.mkdir(parents=True, exist_ok=True)
        make_symlink(self, transaction_dir, outside, directory=True)

        project_io.ProjectTransaction.recover(self.project)

        is_reparse_point = bool(
            getattr(transaction_dir.lstat(), "st_file_attributes", 0) & project_io._REPARSE_POINT
        )
        self.assertTrue(transaction_dir.is_symlink() or is_reparse_point)
        self.assertEqual(b"keep", marker.read_bytes())

    def test_recover_restores_interrupted_publishing_transaction(self):
        real_replace = project_io.os.replace
        calls = 0

        def interrupt_after_first(source, destination, **kwargs):
            nonlocal calls
            source_path = Path(source)
            if source_path.name.startswith("staged-"):
                calls += 1
                if calls == 2:
                    raise KeyboardInterrupt("simulated process interruption")
            return real_replace(source, destination, **kwargs)

        tx = project_io.ProjectTransaction(self.project, "composition")
        tx.__enter__()
        tx.stage_bytes("pages/page-001.png", b"new-one")
        tx.stage_bytes("pages/page-002.png", b"new-two")
        try:
            with mock.patch.object(project_io.os, "replace", side_effect=interrupt_after_first):
                tx.commit()
        except KeyboardInterrupt:
            pass
        finally:
            if tx._lock is not None:
                tx._lock.__exit__(None, None, None)
                tx._lock = None

        project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())
        self.assertEqual(b"old-two", (self.project / "pages/page-002.png").read_bytes())

    def test_recover_restores_target_replaced_before_a_crash(self):
        # A write entry carries no "operation" key; recovery must still roll
        # it back. Regression test: an over-strict journal shape check once
        # skipped these journals entirely, leaking staged bytes into the
        # project after an interrupted publish.
        tx_dir = self.project / "logs/transactions/1"
        tx_dir.mkdir(parents=True)
        (tx_dir / "backup-001-artifact.json").write_bytes(b"original")
        (tx_dir / "staged-001-artifact.json").write_bytes(b"new")
        (self.project / "artifact.json").write_bytes(b"new")
        (tx_dir / "journal.json").write_text(
            json.dumps(
                {
                    "schema_version": "1.0",
                    "operation": "composition",
                    "phase": "publishing",
                    "targets": [
                        {
                            "path": "artifact.json",
                            "backup": "logs/transactions/1/backup-001-artifact.json",
                            "staged": "logs/transactions/1/staged-001-artifact.json",
                        }
                    ],
                }
            )
        )
        project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"original", (self.project / "artifact.json").read_bytes())

    def test_recover_skips_journal_with_unknown_entry_operation(self):
        tx_dir = self.project / "logs/transactions/1"
        tx_dir.mkdir(parents=True)
        (self.project / "artifact.json").write_bytes(b"untouched")
        (tx_dir / "journal.json").write_text(
            json.dumps(
                {
                    "schema_version": "1.0",
                    "phase": "publishing",
                    "targets": [{"path": "artifact.json", "operation": "explode"}],
                }
            )
        )
        with self.assertRaises(project_io.ProjectRecoveryError):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"untouched", (self.project / "artifact.json").read_bytes())
        self.assertTrue(list(tx_dir.glob("journal.quarantined*.json")))
        project_io.ProjectTransaction.recover(self.project)

    def test_rollback_removes_newly_created_targets_without_backup(self):
        real_replace = project_io.os.replace
        staged_calls = 0

        def fail_second_publish(source, destination, **kwargs):
            nonlocal staged_calls
            if Path(source).name.startswith("staged-"):
                staged_calls += 1
                if staged_calls == 2:
                    raise OSError("injected second publish failure")
            return real_replace(source, destination, **kwargs)

        with self.assertRaisesRegex(OSError, "injected second publish failure"):
            with mock.patch.object(project_io.os, "replace", side_effect=fail_second_publish):
                with project_io.ProjectTransaction(self.project, "composition") as transaction:
                    transaction.stage_bytes("pages/page-003.png", b"new-page")
                    transaction.stage_bytes("pages/page-004.png", b"another-new")
                    transaction.commit()
        self.assertFalse((self.project / "pages/page-003.png").exists())
        self.assertFalse((self.project / "pages/page-004.png").exists())
        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())
        self.assertEqual(b"old-two", (self.project / "pages/page-002.png").read_bytes())

    def test_recover_removes_newly_created_targets_after_interrupted_first_composition(self):
        (self.project / "pages/page-001.png").unlink()
        (self.project / "pages/page-002.png").unlink()
        real_replace = project_io.os.replace
        calls = 0

        def interrupt_after_first(source, destination, **kwargs):
            nonlocal calls
            source_path = Path(source)
            if source_path.name.startswith("staged-"):
                calls += 1
                if calls == 1:
                    raise KeyboardInterrupt("simulated interruption")
            return real_replace(source, destination, **kwargs)

        tx = project_io.ProjectTransaction(self.project, "first-composition")
        tx.__enter__()
        tx.stage_bytes("pages/page-001.png", b"page-one")
        tx.stage_bytes("pages/page-002.png", b"page-two")
        try:
            with mock.patch.object(project_io.os, "replace", side_effect=interrupt_after_first):
                tx.commit()
        except KeyboardInterrupt:
            pass
        finally:
            if tx._lock is not None:
                tx._lock.__exit__(None, None, None)
                tx._lock = None
        project_io.ProjectTransaction.recover(self.project)
        self.assertFalse((self.project / "pages/page-001.png").exists())
        self.assertFalse((self.project / "pages/page-002.png").exists())

    def test_stage_bytes_rejects_traversal(self):
        with project_io.ProjectTransaction(self.project, "test") as transaction:
            with self.assertRaises(ValueError):
                transaction.stage_bytes("../outside.bin", b"escaped")
            with self.assertRaises(ValueError):
                transaction.stage_bytes("sub/../../../outside.bin", b"escaped")
            with self.assertRaises(ValueError):
                transaction.stage_bytes("C:outside.bin", b"drive-path")
            with self.assertRaises(ValueError):
                transaction.stage_bytes(r"\\server\share\file.bin", b"unc-path")
        self.assertFalse((self.project.parent / "outside.bin").is_file())

    def test_append_bytes_rolls_back_after_a_later_publish_failure(self):
        event_path = self.project / "logs/events.jsonl"
        event_path.write_bytes(b'{"event":"before"}\n')
        before = event_path.read_bytes()
        real_replace = project_io.os.replace

        def fail_staged_replace(source, destination, **kwargs):
            if Path(source).name.startswith("staged-"):
                raise OSError("injected replacement failure")
            return real_replace(source, destination, **kwargs)

        with self.assertRaisesRegex(OSError, "injected replacement failure"):
            with mock.patch.object(project_io.os, "replace", side_effect=fail_staged_replace):
                with project_io.ProjectTransaction(self.project, "append") as transaction:
                    transaction.append_bytes("logs/events.jsonl", b'{"event":"after"}\n')
                    transaction.stage_bytes("pages/page-001.png", b"new-one")

        self.assertEqual(before, event_path.read_bytes())

    def test_recover_restores_interrupted_append_with_torn_tail(self):
        event_path = self.project / "logs/events.jsonl"
        before = b'{"event":"before"}\n{"event":"torn"'
        event_path.write_bytes(before)
        transaction = project_io.ProjectTransaction(self.project, "append")
        transaction.__enter__()
        transaction.append_bytes(
            "logs/events.jsonl", b'{"event":"after"}\n', repair_torn_jsonl=True
        )
        transaction._phase = "publishing"
        transaction._write_journal()
        with project_io.open_contained(
            self.project,
            "logs/events.jsonl",
            flags=os.O_RDWR,
        ) as handle:
            handle.seek(transaction._journal[0]["repair_size"])
            handle.truncate()
            handle.write(b'{"event":"after"}\n')
            handle.flush()
            os.fsync(handle.fileno())
        transaction._lock.__exit__(None, None, None)
        transaction._lock = None

        project_io.ProjectTransaction.recover(self.project)

        self.assertEqual(before, event_path.read_bytes())

    def test_append_repairs_large_torn_tail_without_reordering_chunks(self):
        event_path = self.project / "logs/events.jsonl"
        valid = b'{"event":"before"}\n'
        torn = b"x" * (64 * 1024 + 17)
        event_path.write_bytes(valid + torn)

        with project_io.ProjectTransaction(self.project, "append") as transaction:
            transaction.append_bytes(
                "logs/events.jsonl",
                b'{"event":"after"}\n',
                repair_torn_jsonl=True,
            )

        self.assertEqual(valid + b'{"event":"after"}\n', event_path.read_bytes())

    def _write_journal(self, tid, targets, *, phase="publishing", files=None):
        tx_dir = self.project / f"logs/transactions/{tid}"
        tx_dir.mkdir(parents=True, exist_ok=True)
        for name, payload in (files or {}).items():
            (tx_dir / name).write_bytes(payload)
        (tx_dir / "journal.json").write_text(
            json.dumps(
                {
                    "schema_version": "1.0",
                    "operation": "test",
                    "phase": phase,
                    "targets": targets,
                }
            )
        )
        return tx_dir

    def test_new_transaction_recovers_leftover_journal_before_mutating(self):
        # #537: a crash-leftover journal must be rolled back when the next
        # transaction starts, not after newer work has committed on top.
        (self.project / "pages/page-001.png").write_bytes(b"partial")
        self._write_journal(
            1,
            [
                {
                    "path": "pages/page-001.png",
                    "backup": "logs/transactions/1/backup-001-page-001.png",
                    "staged": "logs/transactions/1/staged-001-page-001.png",
                }
            ],
            files={"backup-001-page-001.png": b"old-one"},
        )

        with project_io.ProjectTransaction(self.project, "lettering") as transaction:
            transaction.stage_bytes("pages/page-001.png", b"newer")

        self.assertEqual(b"newer", (self.project / "pages/page-001.png").read_bytes())
        project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"newer", (self.project / "pages/page-001.png").read_bytes())

    def test_transaction_under_manual_lock_recovers_leftover_journal(self):
        (self.project / "pages/page-001.png").write_bytes(b"partial")
        self._write_journal(
            1,
            [
                {
                    "path": "pages/page-001.png",
                    "backup": "logs/transactions/1/backup-001-page-001.png",
                    "staged": "logs/transactions/1/staged-001-page-001.png",
                }
            ],
            files={"backup-001-page-001.png": b"old-one"},
        )

        with project_io.ProjectLock(self.project):
            with project_io.ProjectTransaction(self.project, "export") as transaction:
                # Recovery must already have run at transaction entry, before
                # anything is staged under the manual lock.
                self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())
                transaction.stage_bytes("pages/page-001.png", b"newer")

        self.assertEqual(b"newer", (self.project / "pages/page-001.png").read_bytes())

    def test_nested_transaction_does_not_recover_outer_transaction(self):
        with project_io.ProjectTransaction(self.project, "outer") as outer:
            outer.stage_bytes("pages/page-001.png", b"outer-new")
            with project_io.ProjectTransaction(self.project, "inner") as inner:
                inner.stage_bytes("pages/page-002.png", b"inner-new")

        self.assertEqual(b"outer-new", (self.project / "pages/page-001.png").read_bytes())
        self.assertEqual(b"inner-new", (self.project / "pages/page-002.png").read_bytes())

    def test_recover_rolls_back_multiple_journals_newest_first(self):
        (self.project / "artifact.json").write_bytes(b"v2-partial")
        self._write_journal(
            1,
            [
                {
                    "path": "artifact.json",
                    "backup": "logs/transactions/1/backup-001-artifact.json",
                    "staged": "logs/transactions/1/staged-001-artifact.json",
                }
            ],
            files={"backup-001-artifact.json": b"v0"},
        )
        self._write_journal(
            2,
            [
                {
                    "path": "artifact.json",
                    "backup": "logs/transactions/2/backup-001-artifact.json",
                    "staged": "logs/transactions/2/staged-001-artifact.json",
                }
            ],
            files={"backup-001-artifact.json": b"v1-partial"},
        )

        project_io.ProjectTransaction.recover(self.project)

        self.assertEqual(b"v0", (self.project / "artifact.json").read_bytes())

    def test_recover_failing_entry_does_not_wedge_or_block_other_entries(self):
        # #538: logs/events.jsonl replaced by a directory must not abort
        # rollback of the other entries or wedge every later recover().
        (self.project / "logs/events.jsonl").mkdir()
        (self.project / "pages/page-001.png").write_bytes(b"partial")
        tx_dir = self._write_journal(
            1,
            [
                {
                    "path": "pages/page-001.png",
                    "backup": "logs/transactions/1/backup-001-page-001.png",
                    "staged": "logs/transactions/1/staged-001-page-001.png",
                },
                {
                    "operation": "append",
                    "path": "logs/events.jsonl",
                    "original_exists": False,
                    "original_size": 0,
                    "repair_size": 0,
                    "original_tail": "",
                    "payload": "e30K",
                },
            ],
            files={"backup-001-page-001.png": b"old-one"},
        )

        with self.assertRaises(project_io.ProjectRecoveryError):
            project_io.ProjectTransaction.recover(self.project)

        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())
        self.assertTrue((self.project / "logs/events.jsonl").is_dir())
        self.assertFalse((tx_dir / "journal.json").exists())
        self.assertTrue(list(tx_dir.glob("journal.quarantined*.json")))
        # Repeat recovery neither raises forever nor retries the bad entry.
        project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())

    def test_append_and_stage_reject_non_regular_targets(self):
        (self.project / "logs/events.jsonl").mkdir()
        with project_io.ProjectTransaction(self.project, "append") as transaction:
            with self.assertRaisesRegex(ValueError, "regular file"):
                transaction.append_bytes("logs/events.jsonl", b"{}\n")
            with self.assertRaisesRegex(ValueError, "regular file"):
                transaction.stage_bytes("logs/events.jsonl", b"replacement")

    def test_commit_rollback_continues_past_failing_entry_and_preserves_journal(self):
        event_path = self.project / "logs/events.jsonl"
        event_path.write_bytes(b'{"event":"before"}\n')
        real_replace = project_io.os.replace

        def fail_second_page(source, destination, **kwargs):
            if Path(source).name.startswith("staged-") and Path(destination).name == "page-002.png":
                raise OSError("injected publish failure")
            return real_replace(source, destination, **kwargs)

        with (
            mock.patch.object(project_io.os, "replace", side_effect=fail_second_page),
            mock.patch.object(
                project_io.ProjectTransaction,
                "_rollback_append",
                side_effect=OSError("injected append rollback failure"),
            ),
            self.assertRaises(project_io.ProjectRecoveryError),
        ):
            with project_io.ProjectTransaction(self.project, "mixed") as transaction:
                transaction.stage_bytes("pages/page-001.png", b"new-one")
                transaction.append_bytes("logs/events.jsonl", b'{"event":"after"}\n')
                transaction.stage_bytes("pages/page-002.png", b"new-two")
                transaction.commit()

        # The replace entry rolled back despite the append rollback failure,
        # and the journal survives so a later recover() can finish the job.
        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())
        journals = list((self.project / "logs/transactions").glob("*/journal.json"))
        self.assertEqual(1, len(journals))
        project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b'{"event":"before"}\n', event_path.read_bytes())
        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())

    def test_malformed_journals_do_not_abort_recovery_of_other_transactions(self):
        corrupt = self.project / "logs/transactions/1"
        corrupt.mkdir(parents=True)
        (corrupt / "journal.json").write_text("{not json")
        (self.project / "pages/page-001.png").write_bytes(b"partial")
        self._write_journal(
            2,
            [
                {
                    "path": "pages/page-001.png",
                    "backup": "logs/transactions/2/backup-001-page-001.png",
                    "staged": "logs/transactions/2/staged-001-page-001.png",
                }
            ],
            files={"backup-001-page-001.png": b"old-one"},
        )
        malformed = self._write_journal(
            3,
            [{"operation": "append", "path": "logs/events.jsonl"}],
        )

        with self.assertRaises(project_io.ProjectRecoveryError):
            project_io.ProjectTransaction.recover(self.project)

        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())
        self.assertTrue(list(corrupt.glob("journal.quarantined*.json")))
        self.assertTrue(list(malformed.glob("journal.quarantined*.json")))
        project_io.ProjectTransaction.recover(self.project)

    def test_recover_rejects_crafted_journal_backup_outside_transaction(self):
        # #542 (copied-project defense in depth): a backup pointer at an
        # arbitrary contained file must not overwrite project.json.
        (self.project / "project.json").write_bytes(b'{"project_id":"demo"}')
        (self.project / "source").mkdir()
        (self.project / "source/input.txt").write_bytes(b"attacker text")
        (self.project / "plan").mkdir()
        (self.project / "plan/story-plan.json").write_bytes(b"plan")
        tx_dir = self._write_journal(
            1,
            [
                {
                    "path": "plan/story-plan.json",
                    "backup": None,
                    "staged": "logs/transactions/1/staged-002-story-plan.json",
                },
                {
                    "path": "project.json",
                    "backup": "source/input.txt",
                    "staged": "logs/transactions/1/staged-001-project.json",
                },
            ],
        )

        with self.assertRaisesRegex(
            project_io.ProjectRecoveryError, "outside its transaction directory"
        ):
            project_io.ProjectTransaction.recover(self.project)

        self.assertEqual(b'{"project_id":"demo"}', (self.project / "project.json").read_bytes())
        self.assertEqual(b"plan", (self.project / "plan/story-plan.json").read_bytes())
        self.assertTrue(list(tx_dir.glob("journal.quarantined*.json")))
        project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b'{"project_id":"demo"}', (self.project / "project.json").read_bytes())

    def test_recover_rejects_protected_targets_and_oversized_append(self):
        (self.project / "logs/events.jsonl").write_bytes(b'{"event":"before"}\n')
        self._write_journal(
            1,
            [
                {
                    "operation": "append",
                    "path": "logs/events.jsonl",
                    "original_exists": True,
                    "original_size": 10**12,
                    "repair_size": 10**12,
                    "original_tail": "",
                    "payload": "e30K",
                }
            ],
        )
        with self.assertRaises(project_io.ProjectRecoveryError):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b'{"event":"before"}\n', (self.project / "logs/events.jsonl").read_bytes())

        self._write_journal(
            2,
            [
                {
                    "path": ".comic-sol.lock",
                    "backup": None,
                    "staged": "logs/transactions/2/staged-001-lock",
                }
            ],
        )
        with self.assertRaisesRegex(project_io.ProjectRecoveryError, "protected engine state"):
            project_io.ProjectTransaction.recover(self.project)

    def test_legitimate_project_json_transaction_commits_and_recovers(self):
        (self.project / "project.json").write_bytes(b'{"version":1}')
        with project_io.ProjectTransaction(self.project, "manifest") as transaction:
            transaction.stage_bytes("project.json", b'{"version":2}')
        self.assertEqual(b'{"version":2}', (self.project / "project.json").read_bytes())

        (self.project / "project.json").write_bytes(b'{"version":3-partial}')
        self._write_journal(
            9,
            [
                {
                    "path": "project.json",
                    "backup": "logs/transactions/9/backup-001-project.json",
                    "staged": "logs/transactions/9/staged-001-project.json",
                }
            ],
            files={"backup-001-project.json": b'{"version":2}'},
        )
        project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b'{"version":2}', (self.project / "project.json").read_bytes())

    def test_recover_rejects_journal_entry_with_omitted_backup_key(self):
        # T2: an omitted backup key is not an explicit null (create-undo).
        self._write_journal(
            1,
            [
                {
                    "path": "pages/page-001.png",
                    "staged": "logs/transactions/1/staged-001-page-001.png",
                }
            ],
        )
        with self.assertRaisesRegex(project_io.ProjectRecoveryError, "missing its backup field"):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())
        self.assertTrue(
            list((self.project / "logs/transactions/1").glob("journal.quarantined*.json"))
        )

    def test_recover_rejects_append_entry_with_omitted_tail_or_payload(self):
        event_path = self.project / "logs/events.jsonl"
        event_path.write_bytes(b'{"event":"before"}\n')
        for tid, field, entry in (
            (
                1,
                "payload",
                {
                    "operation": "append",
                    "path": "logs/events.jsonl",
                    "original_exists": True,
                    "original_size": 19,
                    "repair_size": 19,
                    "original_tail": "",
                },
            ),
            (
                2,
                "original_tail",
                {
                    "operation": "append",
                    "path": "logs/events.jsonl",
                    "original_exists": True,
                    "original_size": 19,
                    "repair_size": 19,
                    "payload": "e30K",
                },
            ),
        ):
            tx_dir = self._write_journal(tid, [entry])
            with self.assertRaisesRegex(
                project_io.ProjectRecoveryError, f"missing its {field} field"
            ):
                project_io.ProjectTransaction.recover(self.project)
            self.assertEqual(b'{"event":"before"}\n', event_path.read_bytes())
            self.assertTrue(list(tx_dir.glob("journal.quarantined*.json")))

    def test_commit_rollback_does_not_undo_replacement_that_never_happened(self):
        # T3: inner transaction commits a newer version of the same file;
        # the outer rename then fails, so outer rollback must not clobber it.
        with project_io.ProjectTransaction(self.project, "outer") as outer:
            outer.stage_bytes("pages/page-001.png", b"outer-new")
            with project_io.ProjectTransaction(self.project, "inner") as inner:
                inner.stage_bytes("pages/page-001.png", b"inner-new")
            real_replace = project_io.os.replace

            def fail_outer_rename(source, destination, **kwargs):
                if Path(source).name.startswith("staged-"):
                    raise OSError("injected outer rename failure")
                return real_replace(source, destination, **kwargs)

            with (
                mock.patch.object(project_io.os, "replace", side_effect=fail_outer_rename),
                self.assertRaisesRegex(OSError, "injected outer rename failure"),
            ):
                outer.commit()
            # The outer context exit must not roll back either.
            outer._phase = "rolled_back"

        self.assertEqual(b"inner-new", (self.project / "pages/page-001.png").read_bytes())

    def test_commit_rollback_after_rename_when_directory_fsync_fails(self):
        # T3 sibling: rename succeeded, fsync fails -> still rolls back.
        real_fsync_directory = project_io.fsync_directory
        raised = False

        def fail_after_rename(path):
            nonlocal raised
            if not raised and (self.project / "pages/page-001.png").read_bytes() == b"new-one":
                raised = True
                raise OSError("injected fsync failure")
            return real_fsync_directory(path)

        with (
            mock.patch.object(project_io, "fsync_directory", side_effect=fail_after_rename),
            self.assertRaisesRegex(OSError, "injected fsync failure"),
        ):
            with project_io.ProjectTransaction(self.project, "composition") as transaction:
                transaction.stage_bytes("pages/page-001.png", b"new-one")
                transaction.commit()

        self.assertTrue(raised)
        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())

    def test_quarantined_journal_replay_does_not_undo_newer_commits(self):
        # T4: partial rollback quarantines; later commits land; renaming the
        # journal back must not truncate/delete the newer work.
        event_path = self.project / "logs/events.jsonl"
        before = b'{"event":"before"}\n'
        appended = b'{"event":"appended"}\n'
        event_path.write_bytes(before + appended)
        (self.project / "pages/page-001.png").write_bytes(b"partial")
        tx_dir = self._write_journal(
            1,
            [
                {
                    "operation": "append",
                    "path": "logs/events.jsonl",
                    "original_exists": True,
                    "original_size": len(before),
                    "repair_size": len(before),
                    "original_tail": "",
                    "payload": base64.b64encode(appended).decode("ascii"),
                },
                {
                    "path": "pages/page-001.png",
                    "backup": "logs/transactions/1/backup-002-page-001.png",
                    "staged": "logs/transactions/1/staged-002-page-001.png",
                    "backup_sha256": hashlib.sha256(b"old-one").hexdigest(),
                    "staged_sha256": hashlib.sha256(b"partial").hexdigest(),
                },
            ],
        )
        # Backup is a directory, so the replace rollback fails and the
        # journal quarantines after the append already rolled back.
        (tx_dir / "backup-002-page-001.png").mkdir()
        with self.assertRaises(project_io.ProjectRecoveryError):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(before, event_path.read_bytes())
        quarantined = list(tx_dir.glob("journal.quarantined*.json"))
        self.assertEqual(1, len(quarantined))

        with project_io.ProjectTransaction(self.project, "newer") as transaction:
            transaction.append_bytes("logs/events.jsonl", b'{"event":"newer"}\n')
            transaction.stage_bytes("pages/page-001.png", b"newer-page")

        # Repair the backup so replay reaches the replacement digest guard
        # instead of failing earlier on the directory at the backup path.
        (tx_dir / "backup-002-page-001.png").rmdir()
        (tx_dir / "backup-002-page-001.png").write_bytes(b"old-one")
        quarantined[0].rename(tx_dir / "journal.json")
        with self.assertRaisesRegex(
            project_io.ProjectRecoveryError, "page-001.png.*writes resumed"
        ):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(before + b'{"event":"newer"}\n', event_path.read_bytes())
        self.assertEqual(b"newer-page", (self.project / "pages/page-001.png").read_bytes())

    def test_recover_create_undo_refuses_to_delete_intervening_content(self):
        # T4 sibling: backup:null replay deletes only the bytes the
        # transaction itself published (matched by staged digest).
        created = self.project / "pages/page-003.png"
        created.write_bytes(b"newer-content")
        self._write_journal(
            1,
            [
                {
                    "path": "pages/page-003.png",
                    "backup": None,
                    "staged": "logs/transactions/1/staged-001-page-003.png",
                    "staged_sha256": hashlib.sha256(b"created-by-transaction").hexdigest(),
                }
            ],
            files={"staged-001-page-003.png": b"created-by-transaction"},
        )
        with self.assertRaisesRegex(
            project_io.ProjectRecoveryError, "changed since the transaction"
        ):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"newer-content", created.read_bytes())

    def test_recovery_cleanup_fsync_error_does_not_block_older_journals(self):
        # T5: cleanup fsync failure on the newer journal aggregates and
        # recovery continues with the older journal.
        (self.project / "pages/page-001.png").write_bytes(b"partial-one")
        (self.project / "pages/page-002.png").write_bytes(b"partial-two")
        for tid, page, old in (
            (1, "page-001.png", b"old-one"),
            (2, "page-002.png", b"old-two"),
        ):
            self._write_journal(
                tid,
                [
                    {
                        "path": f"pages/{page}",
                        "backup": f"logs/transactions/{tid}/backup-001-{page}",
                        "staged": f"logs/transactions/{tid}/staged-001-{page}",
                    }
                ],
                files={f"backup-001-{page}": old},
            )
        real_fsync_directory = project_io.fsync_directory
        raised = False

        def fail_first_cleanup_fsync(path):
            nonlocal raised
            if not raised and Path(path).name == "transactions":
                raised = True
                raise OSError("injected cleanup fsync failure")
            return real_fsync_directory(path)

        with (
            mock.patch.object(project_io, "fsync_directory", side_effect=fail_first_cleanup_fsync),
            self.assertRaises(project_io.ProjectRecoveryError),
        ):
            project_io.ProjectTransaction.recover(self.project)

        self.assertTrue(raised)
        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())
        self.assertEqual(b"old-two", (self.project / "pages/page-002.png").read_bytes())
        # Journal already cleaned up; repeat recovery is clean.
        project_io.ProjectTransaction.recover(self.project)

    def test_transaction_id_allocation_stays_within_recovery_range(self):
        # T6: a retained 19-digit directory exhausts the canonical range;
        # entry must fail loudly instead of allocating a 20-digit ID that
        # recovery would silently ignore.
        huge = self.project / "logs/transactions/9999999999999999999"
        huge.mkdir(parents=True)
        (huge / "unrecognized.bin").write_bytes(b"keep")

        with self.assertRaisesRegex(ValueError, "transaction ID"):
            with project_io.ProjectTransaction(self.project, "composition"):
                pass

        names = [entry.name for entry in (self.project / "logs/transactions").iterdir()]
        self.assertTrue(all(len(name) <= 19 for name in names))

    def test_transaction_id_allocation_ignores_noncanonical_names(self):
        for name in ("007", "099999999999999999999", "+5", " 9"):
            retained = self.project / "logs/transactions" / name
            retained.mkdir(parents=True)
            (retained / "unrecognized.bin").write_bytes(b"keep")

        with project_io.ProjectTransaction(self.project, "composition") as transaction:
            transaction.stage_bytes("pages/page-001.png", b"new-one")
            self.assertLessEqual(len(str(transaction._id)), 19)

        self.assertEqual(b"new-one", (self.project / "pages/page-001.png").read_bytes())

    def test_recover_reports_nonregular_journal_node_and_recovers_older(self):
        # T7: journal.json as a directory is malformed, not missing.
        (self.project / "pages/page-001.png").write_bytes(b"partial")
        self._write_journal(
            1,
            [
                {
                    "path": "pages/page-001.png",
                    "backup": "logs/transactions/1/backup-001-page-001.png",
                    "staged": "logs/transactions/1/staged-001-page-001.png",
                }
            ],
            files={"backup-001-page-001.png": b"old-one"},
        )
        bad_dir = self.project / "logs/transactions/2/journal.json"
        bad_dir.mkdir(parents=True)
        (bad_dir / "marker.txt").write_bytes(b"keep")

        with self.assertRaises(project_io.ProjectRecoveryError):
            project_io.ProjectTransaction.recover(self.project)

        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())
        quarantined = list((self.project / "logs/transactions/2").glob("journal.quarantined*"))
        self.assertEqual(1, len(quarantined))
        self.assertEqual(b"keep", (quarantined[0] / "marker.txt").read_bytes())
        # Reported once: repeat recovery proceeds.
        project_io.ProjectTransaction.recover(self.project)

    def test_recover_restores_large_torn_tail_after_crash(self):
        # T8: a torn tail whose base64 form exceeds the generic JSON string
        # cap must still be readable by recovery (journal-specific caps).
        event_path = self.project / "logs/events.jsonl"
        before = b'{"event":"before"}\n' + b"x" * (64 * 1024 + 17)
        event_path.write_bytes(before)
        transaction = project_io.ProjectTransaction(self.project, "append")
        transaction.__enter__()
        transaction.append_bytes(
            "logs/events.jsonl", b'{"event":"after"}\n', repair_torn_jsonl=True
        )
        transaction._phase = "publishing"
        transaction._write_journal()
        entry = transaction._journal[0]
        with project_io.open_contained(
            self.project, "logs/events.jsonl", flags=os.O_RDWR
        ) as handle:
            handle.seek(entry["repair_size"])
            handle.truncate()
            handle.write(b'{"event":"after"}\n')
            handle.flush()
            os.fsync(handle.fileno())
        transaction._lock.__exit__(None, None, None)
        transaction._lock = None

        project_io.ProjectTransaction.recover(self.project)

        self.assertEqual(before, event_path.read_bytes())

    def test_recover_restores_large_append_payload_after_crash(self):
        event_path = self.project / "logs/events.jsonl"
        before = b'{"event":"before"}\n'
        payload = b"y" * (64 * 1024) + b"\n"
        event_path.write_bytes(before)
        transaction = project_io.ProjectTransaction(self.project, "append")
        transaction.__enter__()
        transaction.append_bytes("logs/events.jsonl", payload)
        transaction._phase = "publishing"
        transaction._write_journal()
        with project_io.open_contained(
            self.project, "logs/events.jsonl", flags=os.O_RDWR
        ) as handle:
            handle.seek(0, os.SEEK_END)
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())
        transaction._lock.__exit__(None, None, None)
        transaction._lock = None

        project_io.ProjectTransaction.recover(self.project)

        self.assertEqual(before, event_path.read_bytes())

    def test_append_rejects_payload_over_journal_string_cap_before_publishing(self):
        # T8 writer enforcement: never write a journal recovery cannot read.
        event_path = self.project / "logs/events.jsonl"
        event_path.write_bytes(b'{"event":"before"}\n')
        with mock.patch.object(project_io, "MAX_JOURNAL_STRING_CHARS", 1024, create=True):
            with self.assertRaisesRegex(ValueError, "journal"):
                with project_io.ProjectTransaction(self.project, "append") as transaction:
                    transaction.append_bytes("logs/events.jsonl", b"z" * 4096)
        self.assertEqual(b'{"event":"before"}\n', event_path.read_bytes())

    def test_quarantined_append_replay_refuses_identical_later_payload(self):
        # Round 3 T1: a later transaction appending the *same* bytes as the
        # quarantined payload is indistinguishable by content; once writes
        # have resumed, replay must refuse rather than truncate it.
        event_path = self.project / "logs/events.jsonl"
        before = b'{"event":"before"}\n'
        appended = b'{"event":"same"}\n'
        event_path.write_bytes(before + appended)
        (self.project / "pages/page-001.png").write_bytes(b"partial")
        tx_dir = self._write_journal(
            1,
            [
                {
                    "operation": "append",
                    "path": "logs/events.jsonl",
                    "original_exists": True,
                    "original_size": len(before),
                    "repair_size": len(before),
                    "original_tail": "",
                    "payload": base64.b64encode(appended).decode("ascii"),
                },
                {
                    "path": "pages/page-001.png",
                    "backup": "logs/transactions/1/backup-002-page-001.png",
                    "staged": "logs/transactions/1/staged-002-page-001.png",
                    "backup_sha256": hashlib.sha256(b"old-one").hexdigest(),
                    "staged_sha256": hashlib.sha256(b"partial").hexdigest(),
                },
            ],
        )
        (tx_dir / "backup-002-page-001.png").mkdir()
        with self.assertRaises(project_io.ProjectRecoveryError):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(before, event_path.read_bytes())
        quarantined = list(tx_dir.glob("journal.quarantined*.json"))
        self.assertEqual(1, len(quarantined))

        with project_io.ProjectTransaction(self.project, "newer") as transaction:
            transaction.append_bytes("logs/events.jsonl", appended)

        quarantined[0].rename(tx_dir / "journal.json")
        with self.assertRaisesRegex(project_io.ProjectRecoveryError, "writes resumed"):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(before + appended, event_path.read_bytes())

    def test_staging_phase_journal_never_touches_targets(self):
        # Round 3 T2: nothing is published during staging, so a staging
        # journal (e.g. supplied with a copied project) must not delete or
        # replace anything; it is only cleaned up.
        (self.project / "project.json").write_bytes(b'{"project_id":"demo"}')
        tx_dir = self._write_journal(
            1,
            [
                {
                    "path": "project.json",
                    "backup": None,
                    "staged": "logs/transactions/1/staged-001-project.json",
                    "staged_sha256": hashlib.sha256(b'{"project_id":"demo"}').hexdigest(),
                }
            ],
            phase="staging",
        )
        project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b'{"project_id":"demo"}', (self.project / "project.json").read_bytes())
        self.assertFalse(tx_dir.exists())

    def test_create_undo_without_staged_evidence_refuses_to_delete(self):
        # Round 3 T2: a publishing create-undo whose staged file is absent
        # has no corroborating evidence the target is the transaction's own
        # creation (the copied-project crafted-journal case); preserve it.
        (self.project / "project.json").write_bytes(b'{"project_id":"demo"}')
        tx_dir = self._write_journal(
            1,
            [
                {
                    "path": "project.json",
                    "backup": None,
                    "staged": "logs/transactions/1/staged-001-project.json",
                    "staged_sha256": hashlib.sha256(b'{"project_id":"demo"}').hexdigest(),
                }
            ],
        )
        with self.assertRaisesRegex(project_io.ProjectRecoveryError, "staged"):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b'{"project_id":"demo"}', (self.project / "project.json").read_bytes())
        self.assertTrue(list(tx_dir.glob("journal.quarantined*.json")))

    def test_quarantined_append_replay_refuses_torn_tail_prefix(self):
        # Round 4: after writes resume, a suffix that is a strict prefix of
        # the original torn tail can be a later repaired event, not partial
        # rollback; replay must not rewrite it as the old torn tail.
        event_path = self.project / "logs/events.jsonl"
        before = b'{"event":"before"}\n'
        torn_tail = b'{"x":1}bad'
        payload = b'{"event":"appended"}\n'
        event_path.write_bytes(before + torn_tail)
        (self.project / "pages/page-001.png").write_bytes(b"partial")
        tx_dir = self._write_journal(
            1,
            [
                {
                    "operation": "append",
                    "path": "logs/events.jsonl",
                    "original_exists": True,
                    "original_size": len(before) + len(torn_tail),
                    "repair_size": len(before),
                    "original_tail": base64.b64encode(torn_tail).decode("ascii"),
                    "payload": base64.b64encode(payload).decode("ascii"),
                },
                {
                    "path": "pages/page-001.png",
                    "backup": "logs/transactions/1/backup-002-page-001.png",
                    "staged": "logs/transactions/1/staged-002-page-001.png",
                    "backup_sha256": hashlib.sha256(b"old-one").hexdigest(),
                    "staged_sha256": hashlib.sha256(b"partial").hexdigest(),
                },
            ],
        )
        (tx_dir / "backup-002-page-001.png").mkdir()
        with self.assertRaises(project_io.ProjectRecoveryError):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(before + torn_tail, event_path.read_bytes())
        quarantined = list(tx_dir.glob("journal.quarantined*.json"))
        self.assertEqual(1, len(quarantined))

        # A later transaction repairs the torn tail and appends {"x":1},
        # a strict prefix of the quarantined journal's original tail.
        with project_io.ProjectTransaction(self.project, "newer") as transaction:
            transaction.append_bytes("logs/events.jsonl", b'{"x":1}', repair_torn_jsonl=True)
        self.assertEqual(before + b'{"x":1}', event_path.read_bytes())

        # Repair the backup and target so replay reaches the append guard.
        (tx_dir / "backup-002-page-001.png").rmdir()
        (tx_dir / "backup-002-page-001.png").write_bytes(b"old-one")
        (self.project / "pages/page-001.png").write_bytes(b"old-one")
        quarantined[0].rename(tx_dir / "journal.json")
        with self.assertRaisesRegex(project_io.ProjectRecoveryError, "writes resumed"):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(before + b'{"x":1}', event_path.read_bytes())

    def test_writes_resumed_refuses_legacy_replacement_replay(self):
        # Round 4: a digestless legacy journal cannot verify the target, so
        # after writes resume its backup must not be installed over a newer
        # page; the backup is preserved for manual reconciliation.
        (self.project / "pages/page-001.png").write_bytes(b"partial")
        tx_dir = self._write_journal(
            1,
            [
                {
                    "path": "pages/page-001.png",
                    "backup": "logs/transactions/1/backup-001-page-001.png",
                    "staged": "logs/transactions/1/staged-001-page-001.png",
                },
                {
                    "path": "pages/page-002.png",
                    "backup": "logs/transactions/1/backup-002-page-002.png",
                    "staged": "logs/transactions/1/staged-002-page-002.png",
                    "backup_sha256": hashlib.sha256(b"old-two").hexdigest(),
                    "staged_sha256": hashlib.sha256(b"partial-two").hexdigest(),
                },
            ],
            files={"backup-001-page-001.png": b"old-one"},
        )
        (self.project / "pages/page-002.png").write_bytes(b"partial-two")
        (tx_dir / "backup-002-page-002.png").mkdir()
        with self.assertRaises(project_io.ProjectRecoveryError):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())
        quarantined = list(tx_dir.glob("journal.quarantined*.json"))
        self.assertEqual(1, len(quarantined))

        with project_io.ProjectTransaction(self.project, "newer") as transaction:
            transaction.stage_bytes("pages/page-001.png", b"newer-page")

        # Repair the second backup so replay reaches the legacy entry, and
        # put the legacy target back at bytes a blind restore would replace.
        (tx_dir / "backup-002-page-002.png").rmdir()
        (tx_dir / "backup-002-page-002.png").write_bytes(b"old-two")
        (self.project / "pages/page-002.png").write_bytes(b"old-two")
        # The first rollback consumed the legacy backup; the operator
        # repairs it before re-arming, as in the reported sequence.
        (tx_dir / "backup-001-page-001.png").write_bytes(b"old-one")
        quarantined[0].rename(tx_dir / "journal.json")
        with self.assertRaisesRegex(project_io.ProjectRecoveryError, "writes resumed"):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"newer-page", (self.project / "pages/page-001.png").read_bytes())
        self.assertEqual(b"old-one", (tx_dir / "backup-001-page-001.png").read_bytes())

    def test_interrupted_create_rename_recovers_by_deleting_created_file(self):
        # Round 4: commit moves the staged file into place, so recovery
        # needs independent evidence that survives the rename to undo a
        # newly created file after a crash before the commit marker.
        transaction = project_io.ProjectTransaction(self.project, "composition")
        transaction.__enter__()
        transaction.stage_bytes("pages/page-003.png", b"created-page")
        transaction._phase = "publishing"
        transaction._write_journal()
        staged = contained_project_path(
            self.project, transaction._journal[0]["staged"], must_exist=True
        )
        os.replace(staged, self.project / "pages/page-003.png")
        tx_dir = transaction._dir
        transaction._lock.__exit__(None, None, None)
        transaction._lock = None

        project_io.ProjectTransaction.recover(self.project)

        self.assertFalse((self.project / "pages/page-003.png").exists())
        self.assertFalse(tx_dir.exists())

    def test_long_basename_does_not_extend_transaction_members(self):
        relative = "pages/" + "x" * 230
        with project_io.ProjectTransaction(self.project, "composition") as transaction:
            transaction.stage_bytes(relative, b"first")
            transaction.stage_bytes(relative, b"second")
        self.assertEqual(b"second", (self.project / relative).read_bytes())
        with project_io.ProjectTransaction(self.project, "composition") as transaction:
            transaction.stage_bytes(relative, b"third")
        self.assertEqual(b"third", (self.project / relative).read_bytes())

    def test_retry_syncs_visible_marker_before_publication(self):
        tx_dir = self.project / "logs/transactions/1"
        tx_dir.mkdir(parents=True)
        (tx_dir / "journal.quarantined.json").write_bytes(b"{}")
        page = self.project / "pages/page-001.png"
        attempts = 0
        real_sync = project_io.fsync_directory

        def sync(path):
            nonlocal attempts
            if path.resolve() == tx_dir.resolve():
                self.assertEqual(b"old-one", page.read_bytes())
                attempts += 1
                if attempts == 1:
                    raise OSError("marker sync failed")
            real_sync(path)

        with mock.patch.object(project_io, "fsync_directory", side_effect=sync):
            with self.assertRaisesRegex(OSError, "marker sync failed"):
                with project_io.ProjectTransaction(self.project, "composition"):
                    self.fail("transaction started before sync")
            self.assertTrue((tx_dir / "writes-resumed").is_file())
            with project_io.ProjectTransaction(self.project, "composition") as transaction:
                self.assertEqual(2, attempts)
                transaction.stage_bytes("pages/page-001.png", b"published")
        self.assertEqual(b"published", page.read_bytes())

    def test_resumed_append_undo_does_not_rewrite_restored_tail(self):
        log = self.project / "logs/events.jsonl"
        log.write_bytes(b"head\ntail")
        transaction = project_io.ProjectTransaction(self.project, "append")
        entry = {
            "path": "logs/events.jsonl",
            "original_exists": True,
            "original_size": 9,
            "repair_size": 5,
            "original_tail": base64.b64encode(b"tail").decode("ascii"),
            "payload": base64.b64encode(b"new\n").decode("ascii"),
        }
        with log.open("r+b") as handle, mock.patch.object(project_io, "open_contained") as opened:
            tracked = mock.Mock(wraps=handle)
            opened.return_value.__enter__.return_value = tracked
            transaction._rollback_append(entry, writes_resumed=True)
            tracked.truncate.assert_not_called()
            tracked.write.assert_not_called()
        self.assertEqual(b"head\ntail", log.read_bytes())

    def test_failed_restage_keeps_previous_staged_payload(self):
        # Round 4: restaging C over B must not replace B's staged file
        # before the journal entry is updated; if the restage write fails
        # after its rename, a later commit still publishes B.
        with project_io.ProjectTransaction(self.project, "composition") as transaction:
            transaction.stage_bytes("pages/page-001.png", b"bee")
            real_fsync_directory = project_io.fsync_directory
            raised = False

            def fail_once(path):
                nonlocal raised
                if not raised:
                    raised = True
                    raise OSError("injected fsync failure")
                return real_fsync_directory(path)

            with (
                mock.patch.object(project_io, "fsync_directory", side_effect=fail_once),
                self.assertRaisesRegex(OSError, "injected fsync failure"),
            ):
                transaction.stage_bytes("pages/page-001.png", b"cee")
            self.assertTrue(raised)
        self.assertEqual(b"bee", (self.project / "pages/page-001.png").read_bytes())

    def test_nested_transaction_recovers_abandoned_inner_journal(self):
        # Round 3 T3: a live outer transaction does not prove every journal
        # is live; nested entry recovers abandoned journals, skipping only
        # the genuinely active outer one.
        with project_io.ProjectTransaction(self.project, "outer") as outer:
            outer.stage_bytes("pages/page-001.png", b"outer-new")
            (self.project / "pages/page-002.png").write_bytes(b"partial-two")
            self._write_journal(
                50,
                [
                    {
                        "path": "pages/page-002.png",
                        "backup": "logs/transactions/50/backup-001-page-002.png",
                        "staged": "logs/transactions/50/staged-001-page-002.png",
                        "backup_sha256": hashlib.sha256(b"old-two").hexdigest(),
                        "staged_sha256": hashlib.sha256(b"partial-two").hexdigest(),
                    }
                ],
                files={"backup-001-page-002.png": b"old-two"},
            )
            with project_io.ProjectTransaction(self.project, "inner") as inner:
                self.assertEqual(b"old-two", (self.project / "pages/page-002.png").read_bytes())
                inner.stage_bytes("pages/page-002.png", b"inner-new")
        self.assertEqual(b"outer-new", (self.project / "pages/page-001.png").read_bytes())
        self.assertEqual(b"inner-new", (self.project / "pages/page-002.png").read_bytes())

    def test_recovery_verifies_backup_before_restoring(self):
        # Round 3 T4: missing or damaged backup must not be treated as
        # restored while the target still holds the published bytes.
        (self.project / "pages/page-001.png").write_bytes(b"partial")
        entry = {
            "path": "pages/page-001.png",
            "backup": "logs/transactions/1/backup-001-page-001.png",
            "staged": "logs/transactions/1/staged-001-page-001.png",
            "backup_sha256": hashlib.sha256(b"old-one").hexdigest(),
            "staged_sha256": hashlib.sha256(b"partial").hexdigest(),
        }
        tx_dir = self._write_journal(1, [entry])
        with self.assertRaisesRegex(project_io.ProjectRecoveryError, "backup"):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"partial", (self.project / "pages/page-001.png").read_bytes())
        self.assertTrue(list(tx_dir.glob("journal.quarantined*.json")))

        (self.project / "pages/page-002.png").write_bytes(b"partial-two")
        entry2 = {
            "path": "pages/page-002.png",
            "backup": "logs/transactions/2/backup-001-page-002.png",
            "staged": "logs/transactions/2/staged-001-page-002.png",
            "backup_sha256": hashlib.sha256(b"old-two").hexdigest(),
            "staged_sha256": hashlib.sha256(b"partial-two").hexdigest(),
        }
        self._write_journal(2, [entry2], files={"backup-001-page-002.png": b"damaged"})
        with self.assertRaisesRegex(project_io.ProjectRecoveryError, "backup"):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"partial-two", (self.project / "pages/page-002.png").read_bytes())

    def test_repeated_stage_bytes_coalesces_and_recovers_cleanly(self):
        # Round 3 T5: staging B then C for a file holding A keeps one entry
        # (first backup, last payload); crash after publishing C recovers
        # to A without a false conflict, and commit publishes C.
        transaction = project_io.ProjectTransaction(self.project, "composition")
        transaction.__enter__()
        transaction.stage_bytes("pages/page-001.png", b"bee")
        transaction.stage_bytes("pages/page-001.png", b"cee")
        self.assertEqual(1, len(transaction._journal))
        transaction._phase = "publishing"
        transaction._write_journal()
        (self.project / "pages/page-001.png").write_bytes(b"cee")
        transaction._lock.__exit__(None, None, None)
        transaction._lock = None
        project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())

        with project_io.ProjectTransaction(self.project, "composition") as again:
            again.stage_bytes("pages/page-001.png", b"bee")
            again.stage_bytes("pages/page-001.png", b"cee")
        self.assertEqual(b"cee", (self.project / "pages/page-001.png").read_bytes())

    def test_journal_limits_reserve_space_for_longest_phase(self):
        # Round 3 T6: a journal that exactly fits in "publishing" must also
        # fit the one-byte-longer "rolled_back" phase.
        from comic_sol_product.engine.core_primitives import canonical_json_bytes

        transaction = project_io.ProjectTransaction(self.project, "composition")
        transaction.__enter__()
        try:
            transaction.stage_bytes("pages/page-001.png", b"new-one")
            document = {
                "schema_version": "1.0",
                "operation": "composition",
                "phase": "publishing",
                "targets": transaction._journal,
            }
            exact = len(canonical_json_bytes(document))
            # Exactly publishing-sized is refused before publishing: the
            # rolled_back phase needs one more byte.
            with mock.patch.object(project_io, "MAX_JOURNAL_BYTES", exact):
                transaction._phase = "publishing"
                with self.assertRaisesRegex(ValueError, "journal size limit"):
                    transaction._write_journal()
            with mock.patch.object(project_io, "MAX_JOURNAL_BYTES", exact + 1):
                transaction._write_journal()
                transaction._phase = "rolled_back"
                transaction._write_journal()
            journal = json.loads((transaction._dir / "journal.json").read_text())
            self.assertEqual("rolled_back", journal["phase"])
        finally:
            transaction._phase = "rolled_back"
            transaction.__exit__(None, None, None)

    def test_recovery_recognizes_oversized_ids_from_previous_writers(self):
        # Round 3 T7: base Python / native Rust could allocate a 20-digit
        # ID; recovery must recognise it, and allocation must refuse while
        # it is present instead of restarting at 1.
        big = 10**19
        (self.project / "pages/page-001.png").write_bytes(b"partial")
        self._write_journal(
            big,
            [
                {
                    "path": "pages/page-001.png",
                    "backup": f"logs/transactions/{big}/backup-001-page-001.png",
                    "staged": f"logs/transactions/{big}/staged-001-page-001.png",
                    "backup_sha256": hashlib.sha256(b"old-one").hexdigest(),
                    "staged_sha256": hashlib.sha256(b"partial").hexdigest(),
                }
            ],
            files={"backup-001-page-001.png": b"old-one"},
        )
        project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"old-one", (self.project / "pages/page-001.png").read_bytes())

        (self.project / f"logs/transactions/{big}").mkdir(parents=True)
        with self.assertRaisesRegex(ValueError, "exhausted"):
            project_io._find_transaction_dir(self.project / "logs/transactions")

    def test_prior_python_ids_above_u64_are_recovered_or_block_allocation(self):
        for tid in (2**64, 99999999999999999999, 10**20):
            with self.subTest(tid=tid):
                tx_dir = self._write_journal(tid, [], phase="staging")
                with self.assertRaisesRegex(ValueError, "exhausted"):
                    project_io._find_transaction_dir(tx_dir.parent)
                project_io.ProjectTransaction.recover(self.project)
                self.assertFalse(tx_dir.exists())

    def test_quarantine_rename_failure_preserves_journal_and_recovers_older(self):
        for nofollow in (False, True):
            if nofollow and not project_io._HAS_NOFOLLOW:
                continue
            with (
                self.subTest(nofollow=nofollow),
                mock.patch.object(project_io, "_HAS_NOFOLLOW", nofollow),
            ):
                older = self._write_journal(1, [], phase="committed")
                tx_dir = self._write_journal(3 if nofollow else 2, [], phase="invalid")
                journal = tx_dir / "journal.json"
                before = journal.read_bytes()
                with (
                    mock.patch.object(os, "replace", side_effect=OSError("rename failed")),
                    self.assertRaisesRegex(
                        project_io.ProjectRecoveryError,
                        "could not quarantine journal: rename failed",
                    ),
                ):
                    project_io.ProjectTransaction.recover(self.project)
                self.assertFalse(older.exists())
                self.assertEqual(before, journal.read_bytes())
                self.assertFalse(list(tx_dir.glob("journal.quarantined*.json")))
                with self.assertRaises(project_io.ProjectRecoveryError) as result:
                    project_io.ProjectTransaction.recover(self.project)
                self.assertNotIn("could not quarantine", str(result.exception))
                self.assertFalse(journal.exists())
                quarantined = tx_dir / "journal.quarantined.json"
                self.assertEqual(before, quarantined.read_bytes())
                project_io.ProjectTransaction.recover(self.project)

    def test_quarantine_renames_journal_symlink_without_following(self):
        # Round 3 T8: on the no-O_NOFOLLOW path, quarantine must rename the
        # symlink entry itself, not validate/resolve through it.
        tx_dir = self.project / "logs/transactions/1"
        tx_dir.mkdir(parents=True)
        outside = self.project.parent / "outside-journal.json"
        outside.write_bytes(b"{}")
        make_symlink(self, tx_dir / "journal.json", outside)
        with mock.patch.object(project_io, "_HAS_NOFOLLOW", False):
            with self.assertRaises(project_io.ProjectRecoveryError):
                project_io.ProjectTransaction.recover(self.project)
        self.assertFalse((tx_dir / "journal.json").exists())
        quarantined = list(tx_dir.glob("journal.quarantined*.json"))
        self.assertEqual(1, len(quarantined))
        self.assertTrue(quarantined[0].is_symlink())
        self.assertEqual(b"{}", outside.read_bytes())
        # Reported once: repeat recovery proceeds.
        project_io.ProjectTransaction.recover(self.project)

    def test_journal_limit_failure_classifies_as_cs_sec_002(self):
        # Round 3 T9: the typed limit failure survives recovery aggregation
        # and classifies as CS-SEC-002, not a generic project error.
        from comic_sol_product.errors import classify_exception

        self._write_journal(1, [])
        journal_path = self.project / "logs/transactions/1/journal.json"
        document = json.loads(journal_path.read_text())
        document["operation"] = "x" * 64
        journal_path.write_text(json.dumps(document))
        with mock.patch.object(project_io, "MAX_JOURNAL_STRING_CHARS", 16):
            with self.assertRaises(project_io.ProjectRecoveryError) as caught:
                project_io.ProjectTransaction.recover(self.project)
        self.assertTrue(caught.exception.limit_errors)
        self.assertEqual("CS-SEC-002", classify_exception(caught.exception).code)

    def test_rolled_back_journal_is_terminal_and_not_replayed(self):
        # Round 3 T11: undo already completed; recovery only cleans up and
        # must not replay over a nested transaction's newer bytes.
        (self.project / "pages/page-001.png").write_bytes(b"inner-new")
        tx_dir = self._write_journal(
            1,
            [
                {
                    "path": "pages/page-001.png",
                    "backup": "logs/transactions/1/backup-001-page-001.png",
                    "staged": "logs/transactions/1/staged-001-page-001.png",
                    "backup_sha256": hashlib.sha256(b"old-one").hexdigest(),
                    "staged_sha256": hashlib.sha256(b"outer-new").hexdigest(),
                }
            ],
            phase="rolled_back",
            files={"backup-001-page-001.png": b"old-one"},
        )
        project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"inner-new", (self.project / "pages/page-001.png").read_bytes())
        self.assertFalse(tx_dir.exists())

    def test_recover_rejects_malicious_journal_paths(self):
        tx_dir = self.project / "logs/transactions/1"
        tx_dir.mkdir(parents=True)
        (tx_dir / "journal.json").write_text(
            '{"operation":"composition","phase":"publishing",'
            '"schema_version":"1.0","targets":['
            '{"path":"../outside.bin","backup":null,'
            '"staged":"logs/transactions/1/staged-001.bin"}]}'
        )
        outside = self.project.parent / "outside.bin"
        outside.write_bytes(b"must-survive")
        with self.assertRaises(ValueError):
            project_io.ProjectTransaction.recover(self.project)
        self.assertEqual(b"must-survive", outside.read_bytes())


if __name__ == "__main__":
    unittest.main()
