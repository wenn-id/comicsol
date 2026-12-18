"""Shared trust-boundary helpers for Comic Sol project input and paths."""

from __future__ import annotations

import base64
import errno
import hashlib
import json
import os
import re
import secrets
import shutil
import stat
import sys
import tempfile
import threading
import time
import weakref
from contextlib import contextmanager
from pathlib import Path, PurePosixPath
from typing import BinaryIO, Iterator, cast

from .core_primitives import canonical_json_bytes
from .input_limits import (
    MAX_JSON_BYTES,
    InputResourceLimitError,
    loads_bounded_json,
)
from .raster_limits import MAX_ENCODED_RASTER_BYTES


MAX_SOURCE_BYTES = 200 * 1024
SOURCE_SUFFIXES = {".txt", ".md"}
# No-follow read cap for any single contained file. JSON readers pass the
# smaller JSON limit explicitly; rasters and other binary artifacts are the
# only inputs that may approach this bound.
MAX_READ_BYTES = MAX_ENCODED_RASTER_BYTES
# Transaction journals inline base64 append tails/payloads, so the generic
# JSON bounds (2 MiB / 65,536-char strings) would make a legitimate large
# torn-tail repair unreadable by recovery. Journals get their own documented
# caps, enforced by the writer before anything is published and by the
# recovery reader, so a journal the writer produced is always readable.
MAX_JOURNAL_BYTES = 64 * 1024 * 1024
MAX_JOURNAL_STRING_CHARS = 16 * 1024 * 1024
MAX_JOURNAL_ENTRIES = 65536
# Canonical transaction IDs are ASCII decimal, no leading zeros, at most 19
# digits. Allocation and recovery share this one definition so an allocated
# journal can never be one recovery silently ignores.
MAX_TRANSACTION_ID = 10**19 - 1
# Existing journals from previous writers may carry larger IDs: base Python
# allocated without a cap and native Rust allocates u64. Recovery recognises
# canonical IDs up to the u64 maximum so such a journal is never silently
# skipped; new allocations still stop at MAX_TRANSACTION_ID.
MAX_EXISTING_TRANSACTION_ID = 2**64 - 1
# Marker dropped into a quarantined transaction directory when project
# writes resume (a later transaction starts, or a single-file publisher
# publishes into the project). Its presence disables blind replay: renaming
# the quarantined journal back after that point may only complete undo
# that changes no target bytes.
_WRITES_RESUMED_MARKER = "writes-resumed"


def sha256_file(path: Path) -> str:
    """Return a lowercase SHA-256 digest for a file read without symlink following."""
    digest = hashlib.sha256()
    with open_path_nofollow(Path(path)) as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


_DRIVE = re.compile(r"^[A-Za-z]:")
_WINDOWS_FORBIDDEN_NAME_CHARACTERS = frozenset('<>:"|?*')
_WINDOWS_RESERVED_NAMES = frozenset(
    {
        "con",
        "prn",
        "aux",
        "nul",
        "conin$",
        "conout$",
        *(f"com{suffix}" for suffix in "123456789¹²³"),
        *(f"lpt{suffix}" for suffix in "123456789¹²³"),
    }
)
_LOCK_RETRY_SECONDS = 0.05
PROJECT_OPERATION_LOCK_TIMEOUT = 300.0
# Windows byte-range locks are mandatory, so the locked byte must sit past any
# region readers touch. The PID metadata occupies the first bytes of the file.
_LOCK_BYTE_OFFSET = 4096
_O_NOFOLLOW = getattr(os, "O_NOFOLLOW", 0)
_HAS_NOFOLLOW = _O_NOFOLLOW != 0
_REPARSE_POINT = 0x400
# Match tempfile's eight-character token, not arbitrary journal backup names.
_JOURNAL_TEMP_NAME = re.compile(r"\.journal\.json\.[a-z0-9_]{8}\.tmp")


class ProjectRecoveryError(ValueError):
    """Aggregated transaction-recovery failures, reported after best effort.

    Recovery attempts every journal and every entry it safely can, quarantines
    journals it could not fully roll back (evidence is preserved, never
    deleted), and only then raises this error listing each failure. A repeat
    ``recover()`` therefore does not raise forever for the same journal.
    """

    def __init__(
        self,
        errors: list[str],
        limit_errors: list[InputResourceLimitError] | None = None,
    ):
        self.errors = tuple(errors)
        # Typed resource-limit failures retain their identity through
        # aggregation so public surfaces classify them CS-SEC-002.
        self.limit_errors = tuple(limit_errors or ())
        super().__init__("project transaction recovery incomplete: " + "; ".join(self.errors))


def _binary_fdopen(descriptor: int, mode: str) -> BinaryIO:
    """Open a descriptor as a binary stream with a precise static type."""
    return cast(BinaryIO, os.fdopen(descriptor, mode))


class ProjectLock:
    """Cross-process advisory lock retained at ``.comic-sol.lock``."""

    _thread_state = threading.local()

    def __init__(
        self,
        project_dir: Path,
        timeout: float | None = 10.0,
        *,
        read_only: bool = False,
    ):
        """Initialize lock state for a project directory."""
        self.project_dir = Path(project_dir)
        self.timeout = timeout
        self.read_only = read_only
        self._handle: BinaryIO | None = None
        self._lock_key: Path | None = None
        self._acquisition_depth = 0

    @classmethod
    def _held_locks(cls) -> dict[Path, tuple[BinaryIO, int]]:
        held = getattr(cls._thread_state, "held", None)
        if held is None:
            held = {}
            cls._thread_state.held = held
        return held

    @classmethod
    def _is_held(cls, project_dir: Path) -> bool:
        """Return whether this thread already holds the project lock."""
        return Path(project_dir).resolve(strict=False) in cls._held_locks()

    def __enter__(self) -> "ProjectLock":
        """Acquire the project lock and return it."""
        if self.read_only:
            try:
                root_metadata = self.project_dir.lstat()
            except OSError:
                raise
            if (
                stat.S_ISLNK(root_metadata.st_mode)
                or getattr(root_metadata, "st_file_attributes", 0) & _REPARSE_POINT
            ):
                raise ValueError("project directory must not be a symlink or reparse point")
        key = self.project_dir.resolve(strict=self.read_only)
        held = self._held_locks()
        existing = held.get(key)
        if existing is not None:
            held[key] = (existing[0], existing[1] + 1)
            self._lock_key = key
            self._acquisition_depth += 1
            return self
        deadline = None if self.timeout is None else time.monotonic() + self.timeout
        path = self.project_dir / ".comic-sol.lock"
        flags = os.O_RDWR if os.name == "nt" else os.O_RDONLY
        if not self.read_only:
            flags = os.O_RDWR | os.O_CREAT | os.O_EXCL
        if self.read_only:
            handle = open_path_nofollow(path.absolute(), flags=flags)
        else:
            try:
                descriptor = os.open(path, flags | _O_NOFOLLOW, 0o600)
            except FileExistsError:
                handle = self._open_retained(path)
            else:
                handle = _binary_fdopen(descriptor, "r+b")
                try:
                    handle.write(b"\0")
                    handle.flush()
                except BaseException:
                    handle.close()
                    raise
        self._handle = handle
        acquired = False
        try:
            while True:
                handle.seek(0, os.SEEK_END)
                if handle.tell() == 0:
                    # No metadata means writer crashed between create+write
                    # or truncate+write. Try to acquire flock directly; if
                    # we succeed, no real holder exists (stale lock).
                    try:
                        self._lock(handle)
                        acquired = True
                        break
                    except OSError as error:
                        if not self._retryable(error):
                            raise
                    if deadline is not None and time.monotonic() >= deadline:
                        raise TimeoutError("project is locked by another process")
                else:
                    try:
                        self._lock(handle)
                        acquired = True
                        break
                    except OSError as error:
                        if not self._retryable(error):
                            raise
                        if deadline is not None and time.monotonic() >= deadline:
                            raise TimeoutError("project is locked by another process") from error
                if deadline is None:
                    remaining = _LOCK_RETRY_SECONDS
                else:
                    remaining = max(0.0, deadline - time.monotonic())
                time.sleep(min(_LOCK_RETRY_SECONDS, remaining))
            if not self.read_only:
                handle.seek(0)
                handle.truncate()
                handle.write(f"{os.getpid()}\n".encode("ascii"))
                handle.flush()
            held[key] = (handle, 1)
            self._handle = handle
            self._lock_key = key
            self._acquisition_depth = 1
            return self
        except BaseException:
            try:
                if acquired:
                    try:
                        self._unlock(handle)
                    except BaseException:
                        pass
            finally:
                handle.close()
                self._handle = None
            raise

    @staticmethod
    def _open_retained(path: Path) -> BinaryIO:
        """Reopen an existing lock file without ever following a symlink.

        A symlinked lock path would otherwise be truncated and overwritten with
        PID metadata when the lock is acquired.
        """
        if not _HAS_NOFOLLOW and path.is_symlink():
            raise ValueError("lock path must not be a symlink")
        try:
            descriptor = os.open(path, os.O_RDWR | _O_NOFOLLOW)
        except OSError as error:
            if error.errno in (errno.ELOOP, errno.EMLINK):
                raise ValueError("lock path must not be a symlink") from error
            raise
        return _binary_fdopen(descriptor, "r+b")

    @staticmethod
    def _lock(handle: BinaryIO) -> None:
        """Acquire the platform-specific lock for an open handle."""
        if sys.platform == "win32":
            import msvcrt

            handle.seek(_LOCK_BYTE_OFFSET)
            msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)  # type: ignore[attr-defined]
        else:
            import fcntl

            fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)

    @staticmethod
    def _retryable(error: OSError) -> bool:
        """Report whether a lock acquisition error may be retried."""
        return error.errno in {errno.EACCES, errno.EAGAIN, errno.EDEADLK} or getattr(
            error, "winerror", None
        ) in {33, 36}

    @staticmethod
    def _unlock(handle: BinaryIO) -> None:
        """Release the platform-specific lock for an open handle."""
        if sys.platform == "win32":
            import msvcrt

            handle.seek(_LOCK_BYTE_OFFSET)
            msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)  # type: ignore[attr-defined]
        else:
            import fcntl

            fcntl.flock(handle.fileno(), fcntl.LOCK_UN)

    def __exit__(self, exc_type, exc, traceback) -> None:
        """Release the project lock when leaving its context."""
        if self._lock_key is None or self._acquisition_depth == 0:
            return
        held = self._held_locks()
        existing = held.get(self._lock_key)
        if existing is None:
            self._handle = None
            self._lock_key = None
            self._acquisition_depth = 0
            return
        handle, depth = existing
        key = self._lock_key
        self._acquisition_depth -= 1
        if depth > 1:
            held[key] = (handle, depth - 1)
            if self._acquisition_depth == 0:
                self._handle = None
                self._lock_key = None
            return
        del held[key]
        self._handle = None
        self._lock_key = None
        try:
            self._unlock(handle)
        finally:
            handle.close()


def validate_source_bytes(source: bytes, suffix: str | None = None) -> str:
    """Validate and decode a supported UTF-8 source payload."""
    if not isinstance(source, bytes):
        raise TypeError("source must be bytes")
    if len(source) > MAX_SOURCE_BYTES:
        raise ValueError("source must be at most 200 KiB as UTF-8 bytes")
    if suffix is not None and suffix.lower() not in SOURCE_SUFFIXES:
        raise ValueError("source file must use .txt or .md")
    try:
        return source.decode("utf-8")
    except UnicodeDecodeError as error:
        raise ValueError("source must be valid UTF-8") from error


def normalized_project_relative_path(relative: str | Path) -> str:
    """Return one already-normalized POSIX project-relative path.

    Contract artifacts must use a single lexical spelling so aliases such as
    repeated separators, dot components, trailing separators, and backslashes
    cannot identify one file with different hashes or IDs.
    """
    text = os.fspath(relative)
    if not text or "\x00" in text or "\\" in text or text.startswith("/") or _DRIVE.match(text):
        raise ValueError("path must be a normalized relative project path")
    path = PurePosixPath(text)
    parts = path.parts
    if not parts or any(part in {"", ".", ".."} for part in parts) or path.as_posix() != text:
        raise ValueError("path must be a normalized relative project path")
    return text


def normalized_portable_project_relative_path(relative: str | Path) -> str:
    """Return a normalized project path whose components are Windows-portable."""
    text = normalized_project_relative_path(relative)
    for component in PurePosixPath(text).parts:
        try:
            utf16_units = len(component.encode("utf-16-le")) // 2
        except UnicodeEncodeError as error:
            raise ValueError("path components must be portable to Windows") from error
        base = component.split(".", 1)[0].rstrip(" ").casefold()
        if (
            utf16_units > 255
            or component.endswith((" ", "."))
            or any(
                ord(character) < 32 or character in _WINDOWS_FORBIDDEN_NAME_CHARACTERS
                for character in component
            )
            or base in _WINDOWS_RESERVED_NAMES
        ):
            raise ValueError("path components must be portable to Windows")
    return text


def contained_project_path(
    project_dir: Path,
    relative: str | Path,
    *,
    must_exist: bool = False,
) -> Path:
    """Resolve a safe relative path within a project directory."""
    text = os.fspath(relative).replace("\\", "/")
    if (
        not text
        or "\x00" in text
        or text.startswith("/")
        or _DRIVE.match(text)
        or ".." in text.split("/")
    ):
        raise ValueError("path must be a relative project path")
    root = Path(project_dir).resolve(strict=True)
    unresolved = root.joinpath(*PurePosixPath(text).parts)
    current = unresolved
    while current != root:
        if current.is_symlink():
            raise ValueError("project path must not contain symlinks")
        if os.name == "nt":
            try:
                attributes = getattr(current.stat(follow_symlinks=False), "st_file_attributes", 0)
            except FileNotFoundError:
                attributes = 0
            if attributes & _REPARSE_POINT:
                raise ValueError("project path must not contain symlinks or reparse points")
        current = current.parent
    candidate = unresolved.resolve(strict=must_exist)
    if candidate != root and root not in candidate.parents:
        raise ValueError("path escapes the project directory")
    return candidate


def _relative_parts(relative: str | Path) -> tuple[str, ...]:
    """Return validated relative path components."""
    text = os.fspath(relative).replace("\\", "/")
    if not text or text.startswith("/") or _DRIVE.match(text):
        raise ValueError("path must be a relative project path")
    parts = PurePosixPath(text).parts
    if not parts or any(part in {"", ".", ".."} for part in parts):
        raise ValueError("path must be a relative project path")
    return parts


def _stream_mode(flags: int) -> str:
    """Return the binary file-object mode implied by low-level open flags."""
    if flags & os.O_RDWR:
        return "r+b"
    if flags & os.O_WRONLY:
        return "wb"
    return "rb"


def _open_parent_fd(project_dir: Path, parts: tuple[str, ...], *, create: bool) -> tuple[int, str]:
    """Open the no-follow parent directory descriptor for a path."""
    root = Path(project_dir).resolve(strict=True)
    if os.name == "nt" or not _HAS_NOFOLLOW:
        raise NotImplementedError
    flags = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | _O_NOFOLLOW
    current = os.open(root, flags)
    try:
        for part in parts[:-1]:
            try:
                child = os.open(part, flags, dir_fd=current)
            except FileNotFoundError:
                if not create:
                    raise
                os.mkdir(part, 0o755, dir_fd=current)
                child = os.open(part, flags, dir_fd=current)
            os.close(current)
            current = child
        return current, parts[-1]
    except BaseException:
        os.close(current)
        raise


@contextmanager
def open_contained(
    project_dir: Path, relative: str | Path, *, flags: int = os.O_RDONLY, mode: int = 0
) -> Iterator[BinaryIO]:
    """Open project file without following symlinked path components on POSIX."""
    parts = _relative_parts(relative)
    if os.name == "nt" or not _HAS_NOFOLLOW:
        path = contained_project_path(project_dir, relative, must_exist=not (flags & os.O_CREAT))
        stream = open_path_nofollow(path, flags=flags, mode=mode)
        try:
            yield stream
        finally:
            stream.close()
        return
    else:
        parent_fd, name = _open_parent_fd(project_dir, parts, create=bool(flags & os.O_CREAT))
        try:
            descriptor = os.open(name, flags | _O_NOFOLLOW, mode, dir_fd=parent_fd)
        finally:
            os.close(parent_fd)
    stream = _binary_fdopen(descriptor, _stream_mode(flags))
    try:
        yield stream
    finally:
        stream.close()


def open_path_nofollow(path: Path, *, flags: int = os.O_RDONLY, mode: int = 0) -> BinaryIO:
    """Open absolute path while refusing symlink components on POSIX."""
    path = Path(path)
    if not path.is_absolute():
        raise ValueError("path must be absolute")
    absolute = path.absolute()
    parts = absolute.parts
    if not absolute.is_absolute() or len(parts) < 2:
        raise ValueError("path must be absolute")
    if sys.platform == "darwin" and parts[:2] == ("/", "var"):
        absolute = Path("/private", *parts[1:])
        parts = absolute.parts
    if os.name == "nt" or not _HAS_NOFOLLOW:
        current_path = Path(parts[0])
        for part in parts[1:]:
            current_path /= part
            if current_path.is_symlink():
                raise ValueError("path must not contain symlinks or reparse points")
            try:
                attributes = getattr(
                    current_path.stat(follow_symlinks=False), "st_file_attributes", 0
                )
            except (AttributeError, FileNotFoundError):
                attributes = 0
            if attributes & _REPARSE_POINT:
                raise ValueError("path must not contain symlinks or reparse points")
        return _binary_fdopen(os.open(absolute, flags, mode), _stream_mode(flags))
    directory_flags = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | _O_NOFOLLOW
    current_fd = os.open(parts[0], directory_flags)
    try:
        for part in parts[1:-1]:
            child = os.open(part, directory_flags, dir_fd=current_fd)
            os.close(current_fd)
            current_fd = child
        descriptor = os.open(parts[-1], flags | _O_NOFOLLOW, mode, dir_fd=current_fd)
    finally:
        os.close(current_fd)
    return _binary_fdopen(descriptor, _stream_mode(flags))


def _read_bounded_stream(stream: BinaryIO, *, max_bytes: int) -> bytes:
    """Read one open stream while enforcing a documented byte ceiling.

    The size is checked through the descriptor before reading so a multi-
    gigabyte file is refused without loading it, and the read itself is capped
    one byte above the limit to catch a file that grows between the two.
    """
    st = os.fstat(stream.fileno())
    if not stat.S_ISREG(st.st_mode):
        # FIFOs and device files have no meaningful size and can block or
        # stream forever, so only regular files may enter a bounded read.
        raise InputResourceLimitError("the regular-file input requirement")
    size = st.st_size
    if size > max_bytes:
        raise InputResourceLimitError(f"the file size limit of {max_bytes} bytes")
    payload = stream.read(max_bytes + 1)
    if len(payload) > max_bytes:
        raise InputResourceLimitError(f"the file size limit of {max_bytes} bytes")
    return payload


def read_bytes_nofollow(path: Path, *, max_bytes: int = MAX_READ_BYTES) -> bytes:
    """Read bounded bytes from an absolute path without following symlinks."""
    with open_path_nofollow(Path(path)) as stream:
        return _read_bounded_stream(stream, max_bytes=max_bytes)


def read_json_nofollow(path: Path, *, require_object: bool = True) -> object:
    """Read and parse one bounded no-follow JSON document."""
    path = Path(path)
    payload = read_bytes_nofollow(path, max_bytes=MAX_JSON_BYTES)
    value = loads_bounded_json(payload, source=path.name)
    if require_object and not isinstance(value, dict):
        raise ValueError(f"expected a JSON object: {path}")
    return value


def read_contained_bytes(
    project_dir: Path,
    relative: str | Path,
    *,
    max_bytes: int = MAX_READ_BYTES,
) -> bytes:
    """Read bounded bytes from a safe relative project path."""
    try:
        with open_contained(project_dir, relative) as stream:
            return _read_bounded_stream(stream, max_bytes=max_bytes)
    except OSError as error:
        if error.errno in (errno.ELOOP, errno.EMLINK):
            raise ValueError("project path must not contain symlinks") from error
        raise


def read_contained_json(project_dir: Path, relative: str | Path) -> object:
    """Read and parse one bounded contained JSON document."""
    payload = read_contained_bytes(project_dir, relative, max_bytes=MAX_JSON_BYTES)
    return loads_bounded_json(payload, source=os.fspath(relative).replace("\\", "/"))


def external_output_path(output_path: Path, project_dir: Path) -> Path:
    """Validate a no-follow output path that is outside a non-symlink project root.

    macOS exposes native temporary directories through root-owned aliases such
    as ``/var`` -> ``/private/var``.  Canonicalize only that platform alias
    before walking caller-controlled components; all remaining links and
    reparse points are rejected.
    """
    project_input = Path(project_dir).expanduser().absolute()
    metadata = project_input.lstat()
    if (
        stat.S_ISLNK(metadata.st_mode)
        or getattr(metadata, "st_file_attributes", 0) & _REPARSE_POINT
    ):
        raise ValueError("project directory must not be a symlink or reparse point")
    project_root = project_input.resolve(strict=True)
    candidate = Path(output_path).expanduser().absolute()
    if candidate == project_input or project_input in candidate.parents:
        raise ValueError("output must be outside the project")
    if sys.platform == "darwin" and candidate.anchor == "/" and len(candidate.parts) > 1:
        native_alias = Path("/") / candidate.parts[1]
        if native_alias.name in {"tmp", "var"} and native_alias.is_symlink():
            candidate = native_alias.resolve(strict=True).joinpath(*candidate.parts[2:])
    current = Path(candidate.anchor)
    for part in candidate.parts[1:]:
        current /= part
        try:
            metadata = current.lstat()
        except FileNotFoundError:
            continue
        if (
            stat.S_ISLNK(metadata.st_mode)
            or getattr(metadata, "st_file_attributes", 0) & _REPARSE_POINT
        ):
            raise ValueError("output path must not contain symlinks or reparse points")
    normalized = candidate.resolve(strict=False)
    if normalized == project_root or project_root in normalized.parents:
        raise ValueError("output must be outside the project")
    return normalized


def durable_external_write(output_path: Path, payload: bytes, *, project_dir: Path) -> Path:
    """Atomically publish bytes outside a project through a no-follow parent walk."""
    target = external_output_path(output_path, project_dir)
    if os.name != "posix" or not _HAS_NOFOLLOW:
        target.parent.mkdir(parents=True, exist_ok=True)
        external_output_path(target, project_dir)
        durable_atomic_write(target, payload)
        external_output_path(target, project_dir)
        return target
    parent_fd, name = _open_parent_fd(Path(target.anchor), target.parts[1:], create=True)
    temporary_name: str | None = None
    try:
        try:
            existing = os.stat(name, dir_fd=parent_fd, follow_symlinks=False)
        except FileNotFoundError:
            existing = None
        if existing is not None and not stat.S_ISREG(existing.st_mode):
            raise ValueError("output must be a regular file")
        for _ in range(100):
            temporary_name = f".{name}.{secrets.token_hex(16)}.tmp"
            try:
                descriptor = os.open(
                    temporary_name,
                    os.O_WRONLY | os.O_CREAT | os.O_EXCL | _O_NOFOLLOW,
                    0o600,
                    dir_fd=parent_fd,
                )
                break
            except FileExistsError:
                continue
        else:
            raise FileExistsError("could not allocate temporary output file")
        with _binary_fdopen(descriptor, "wb") as stream:
            stream.write(payload)
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temporary_name, name, src_dir_fd=parent_fd, dst_dir_fd=parent_fd)
        temporary_name = None
        os.fsync(parent_fd)
    finally:
        if temporary_name is not None:
            try:
                os.unlink(temporary_name, dir_fd=parent_fd)
            except FileNotFoundError:
                pass
        os.close(parent_fd)
    return target


def remove_contained(project_dir: Path, relative: str | Path) -> None:
    """Remove a safe relative project path if it exists."""
    parts = _relative_parts(relative)
    if os.name == "nt" or not _HAS_NOFOLLOW:
        path = contained_project_path(project_dir, relative)
        path.unlink(missing_ok=True)
        return
    parent_fd, name = _open_parent_fd(project_dir, parts, create=False)
    try:
        os.unlink(name, dir_fd=parent_fd)
    except FileNotFoundError:
        pass
    finally:
        os.close(parent_fd)


def replace_contained(project_dir: Path, source: str | Path, destination: str | Path) -> None:
    """Atomically replace destination from source with no-follow parent traversal."""
    source_parts = _relative_parts(source)
    destination_parts = _relative_parts(destination)
    if os.name == "nt" or not _HAS_NOFOLLOW:
        source_path = contained_project_path(project_dir, source, must_exist=True)
        destination_path = contained_project_path(project_dir, destination)
        destination_path.parent.mkdir(parents=True, exist_ok=True)
        os.replace(source_path, destination_path)
        return
    source_fd, source_name = _open_parent_fd(project_dir, source_parts, create=False)
    try:
        destination_fd, destination_name = _open_parent_fd(
            project_dir, destination_parts, create=True
        )
        try:
            os.replace(
                source_name, destination_name, src_dir_fd=source_fd, dst_dir_fd=destination_fd
            )
        finally:
            os.close(destination_fd)
    finally:
        os.close(source_fd)


def fsync_directory(path: Path) -> None:
    """Persist directory metadata; Windows has no stdlib directory fsync."""
    if os.name == "nt":
        return
    descriptor = os.open(path, os.O_RDONLY)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def _atomic_rename_noreplace(source: Path, destination: Path) -> None:
    """Rename one directory entry without replacing an existing destination."""
    if os.name == "nt":
        # Windows MoveFile semantics, exposed by os.rename(), fail when the
        # destination exists. os.replace() would violate the no-clobber contract.
        os.rename(source, destination)
        return

    import ctypes

    library = ctypes.CDLL(None, use_errno=True)
    if sys.platform.startswith("linux"):
        function = getattr(library, "renameat2", None)
        flags = 0x1  # RENAME_NOREPLACE
        at_fdcwd = -100
    elif sys.platform == "darwin":
        function = getattr(library, "renameatx_np", None)
        flags = 0x4  # RENAME_EXCL
        at_fdcwd = -2
    else:
        function = None
        flags = 0
        at_fdcwd = 0
    if function is None:
        raise OSError(errno.ENOTSUP, "atomic no-replace rename is unavailable")

    function.argtypes = [
        ctypes.c_int,
        ctypes.c_char_p,
        ctypes.c_int,
        ctypes.c_char_p,
        ctypes.c_uint,
    ]
    function.restype = ctypes.c_int
    result = function(
        at_fdcwd,
        os.fsencode(source),
        at_fdcwd,
        os.fsencode(destination),
        flags,
    )
    if result == 0:
        return
    error_number = ctypes.get_errno()
    if error_number in {errno.EEXIST, errno.ENOTEMPTY}:
        raise FileExistsError(
            error_number,
            os.strerror(error_number),
            os.fspath(destination),
        )
    raise OSError(error_number, os.strerror(error_number), os.fspath(destination))


def publish_directory_noreplace(
    source: Path,
    destination: Path,
    *,
    expected_identity: tuple[int, int] | None = None,
) -> None:
    """Atomically publish a sibling directory without clobbering any entry.

    Both paths must share one resolved parent so publication cannot cross a
    filesystem boundary. Linux and macOS use their native exclusive rename
    operation; Windows ``os.rename`` already refuses an existing destination.
    When supplied, ``expected_identity`` binds publication to the staging
    directory allocated by the caller.
    """
    source = Path(source)
    destination = Path(destination)
    source_parent = source.parent.resolve(strict=True)
    destination_parent = destination.parent.resolve(strict=True)
    if source_parent != destination_parent:
        raise ValueError("published directory paths must share one parent")
    source_metadata = source.stat(follow_symlinks=False)
    source_identity = (source_metadata.st_dev, source_metadata.st_ino)
    if expected_identity is not None and source_identity != expected_identity:
        raise RuntimeError("staged directory identity changed before publication")
    if not stat.S_ISDIR(source_metadata.st_mode):
        raise ValueError("published source must be a directory")
    if getattr(source_metadata, "st_file_attributes", 0) & _REPARSE_POINT:
        raise ValueError("published source must not be a reparse point")

    _atomic_rename_noreplace(source, destination)
    if expected_identity is not None:
        published_metadata = destination.stat(follow_symlinks=False)
        published_identity = (published_metadata.st_dev, published_metadata.st_ino)
        if published_identity != expected_identity:
            try:
                _atomic_rename_noreplace(destination, source)
            except OSError as error:
                raise RuntimeError(
                    "staged directory identity changed during publication and restoration failed"
                ) from error
            raise RuntimeError("staged directory identity changed during publication")
    fsync_directory(destination_parent)


def fsync_directory_tree(root: Path) -> None:
    """Durably persist every directory entry in a staged tree on POSIX."""
    if os.name == "nt":
        return
    root = Path(root)
    directories = [root]
    for current, names, _files in os.walk(root):
        current_path = Path(current)
        for name in names:
            child = current_path / name
            metadata = child.stat(follow_symlinks=False)
            if stat.S_ISLNK(metadata.st_mode) or (
                getattr(metadata, "st_file_attributes", 0) & _REPARSE_POINT
            ):
                raise ValueError("staged directory tree must not contain links")
            directories.append(child)
    for directory in reversed(directories):
        fsync_directory(directory)


def quarantine_owned_file(path: Path, identity: tuple[int, int]) -> Path | None:
    """Move an owned regular file out of its public path without deleting it."""
    path = Path(path)
    try:
        metadata = path.stat(follow_symlinks=False)
    except FileNotFoundError:
        return None
    if (metadata.st_dev, metadata.st_ino) != identity:
        return None
    if not stat.S_ISREG(metadata.st_mode) or (
        getattr(metadata, "st_file_attributes", 0) & _REPARSE_POINT
    ):
        return None

    parent = path.parent
    for _attempt in range(16):
        quarantine = parent / f".comic-sol-rollback-{secrets.token_hex(16)}.tmp"
        try:
            _atomic_rename_noreplace(path, quarantine)
        except FileExistsError:
            continue
        break
    else:
        raise FileExistsError(errno.EEXIST, "could not allocate rollback quarantine")

    moved = quarantine.stat(follow_symlinks=False)
    if (moved.st_dev, moved.st_ino) != identity or not stat.S_ISREG(moved.st_mode):
        try:
            _atomic_rename_noreplace(quarantine, path)
        except FileExistsError as error:
            raise RuntimeError("file path changed during rollback") from error
        return None

    fsync_directory(parent)
    return quarantine


def cleanup_owned_directory(path: Path, identity: tuple[int, int]) -> bool:
    """Remove an owned directory through a random quarantine name.

    The atomic quarantine step is validated against the allocation identity
    before recursive deletion. If the source name was substituted, the moved
    entry is restored rather than deleted.
    """
    path = Path(path)
    try:
        metadata = path.stat(follow_symlinks=False)
    except FileNotFoundError:
        return False
    if (metadata.st_dev, metadata.st_ino) != identity:
        return False
    if not stat.S_ISDIR(metadata.st_mode) or (
        getattr(metadata, "st_file_attributes", 0) & _REPARSE_POINT
    ):
        return False

    parent = path.parent
    for _attempt in range(16):
        quarantine = parent / f".comic-sol-cleanup-{secrets.token_hex(16)}.tmp"
        try:
            _atomic_rename_noreplace(path, quarantine)
        except FileExistsError:
            continue
        break
    else:
        raise FileExistsError(errno.EEXIST, "could not allocate cleanup quarantine")

    moved = quarantine.stat(follow_symlinks=False)
    if (moved.st_dev, moved.st_ino) != identity:
        try:
            _atomic_rename_noreplace(quarantine, path)
        except FileExistsError as error:
            raise RuntimeError("staging path changed during cleanup") from error
        return False

    shutil.rmtree(quarantine)
    fsync_directory(parent)
    return True


def durable_atomic_write(path: Path, payload: bytes) -> None:
    """Atomically publish bytes and durably persist file and directory metadata."""
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary: Path | None = None
    try:
        with tempfile.NamedTemporaryFile(
            "wb",
            dir=path.parent,
            prefix=f".{path.name}.",
            suffix=".tmp",
            delete=False,
        ) as handle:
            temporary = Path(handle.name)
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temporary, path)
        temporary = None
        fsync_directory(path.parent)
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


def _canonical_transaction_id(name: str) -> int | None:
    """Return the transaction ID for a canonical directory name, else None.

    Canonical form is ASCII decimal, no leading zeros/signs/whitespace.
    Existing IDs up to the u64 maximum are recognised (previous writers
    could allocate them); allocation separately caps new IDs.
    """
    if (
        name.isascii()
        and name.isdigit()
        and len(name) <= 20
        and str(int(name)) == name
        and 0 < int(name) <= MAX_EXISTING_TRANSACTION_ID
    ):
        return int(name)
    return None


def _find_transaction_dir(transaction_dir: Path) -> int:
    """Return the next available canonical numeric transaction ID.

    Non-canonical names (leading zeros, signs, whitespace) are not
    transaction IDs recovery would recognise, so they do not influence
    allocation. An existing oversized ID from a previous writer blocks
    allocation loudly instead of restarting at 1 beside it.
    """
    biggest = 0
    if transaction_dir.is_dir():
        for entry in transaction_dir.iterdir():
            value = _canonical_transaction_id(entry.name)
            if value is not None and value > biggest:
                biggest = value
    if biggest >= MAX_TRANSACTION_ID:
        raise ValueError(
            "transaction ID range exhausted; refusing to allocate an ID "
            "recovery would not recognise"
        )
    return biggest + 1


def _is_journal_temp_file(path: Path) -> bool:
    """Return whether path is a regular journal publication temporary."""
    if _JOURNAL_TEMP_NAME.fullmatch(path.name) is None:
        return False
    try:
        metadata = path.lstat()
    except OSError:
        return False
    return stat.S_ISREG(metadata.st_mode) and not (
        getattr(metadata, "st_file_attributes", 0) & _REPARSE_POINT
    )


class ProjectTransaction:
    """Durable journal-backed all-or-nothing batch of file replacements.

    Acquires ``ProjectLock`` on enter, creates a numbered transaction
    directory under ``logs/transactions/<id>/``, writes a durable canonical
    journal before the first replace, and either commits or rolls back on exit.
    """

    JOURNAL_SCHEMA_VERSION = "1.0"
    _thread_state = threading.local()

    @classmethod
    def _active_transactions(cls) -> dict[Path, dict[int, weakref.ref]]:
        active = getattr(cls._thread_state, "active", None)
        if active is None:
            active = {}
            cls._thread_state.active = active
        return active

    def _register_active(self) -> None:
        if self._id is not None:
            key = self.project_dir.resolve(strict=False)
            self._active_transactions().setdefault(key, {})[self._id] = weakref.ref(self)

    def _unregister_active(self) -> None:
        if self._id is None:
            return
        key = self.project_dir.resolve(strict=False)
        active = self._active_transactions()
        ids = active.get(key)
        if ids is not None:
            ids.pop(self._id, None)
            if not ids:
                del active[key]

    @classmethod
    def _active_transaction_ids(cls, project_dir: Path) -> set[int]:
        """IDs of transactions this thread is genuinely still running.

        An abandoned transaction object (lock released without ``__exit__``,
        as crash-simulation tests do) is not live: its journal is exactly
        the crash debris recovery exists to roll back.
        """
        key = Path(project_dir).resolve(strict=False)
        registered = cls._active_transactions().get(key, {})
        live = set()
        for tid, reference in list(registered.items()):
            transaction = reference()
            if transaction is None or transaction._lock is None or transaction._dir is None:
                registered.pop(tid, None)
            else:
                live.add(tid)
        return live

    def __init__(
        self,
        project_dir: Path,
        operation: str,
        *,
        lock_timeout: float | None = PROJECT_OPERATION_LOCK_TIMEOUT,
    ) -> None:
        """Initialize an unpublished project transaction."""
        self.project_dir = Path(project_dir)
        self.operation = operation
        self.lock_timeout = lock_timeout
        self._lock: ProjectLock | None = None
        self._dir: Path | None = None
        self._journal: list[dict] = []
        self._phase: str | None = None
        self._id: int | None = None
        self._rollback_incomplete = False

    def __enter__(self) -> "ProjectTransaction":
        """Start a transaction while holding the project lock.

        Any interrupted transaction left by an earlier process is rolled
        back first, before this transaction allocates its journal, so a
        later ``recover()`` can never undo work committed here. Nested
        entry recovers too: a live outer transaction does not prove every
        journal is live, and recovery skips only genuinely active IDs, so
        an abandoned inner journal is still undone before new work starts.
        Starting a transaction also marks quarantined journals as
        writes-resumed, disabling blind replay of their undo afterwards.
        """
        self._lock = ProjectLock(self.project_dir, timeout=self.lock_timeout).__enter__()
        try:
            self.recover(self.project_dir)
            base = contained_project_path(self.project_dir, "logs/transactions")
            self._mark_quarantined_writes_resumed(base)
            base.mkdir(parents=True, exist_ok=True)
            self._id = _find_transaction_dir(base)
            transaction_dir = base / str(self._id)
            transaction_dir.mkdir(parents=True)
            self._dir = transaction_dir
            self._register_active()
            self._phase = "staging"
            self._write_journal()
            return self
        except BaseException:
            error = sys.exc_info()
            try:
                if self._dir is not None:
                    self._cleanup()
            except OSError:
                pass
            finally:
                self._unregister_active()
                self._lock.__exit__(*error)
            raise

    @staticmethod
    def mark_writes_resumed(project_dir: Path) -> None:
        """Record that project writes are resuming beside quarantined journals.

        Every project writer that does not start a transaction (single-file
        atomic publication) must call this under the project lock, after
        recovery and before publishing, so a quarantined journal re-armed
        later cannot undo the new bytes. Read-only operations must not call
        it: merely inspecting a project does not resume writes. The lock is
        re-entrant, so callers already holding it are unaffected.
        """
        project_dir = Path(project_dir)
        with ProjectLock(project_dir):
            base = contained_project_path(project_dir, "logs/transactions")
            ProjectTransaction._mark_quarantined_writes_resumed(base)

    @staticmethod
    def _mark_quarantined_writes_resumed(base: Path) -> None:
        """Record that writes resumed beside quarantined journals.

        After this marker exists, renaming a quarantined journal back to
        ``journal.json`` can no longer blindly replay undo: content checks
        cannot distinguish the transaction's own bytes from a later commit
        of identical bytes, so replay only completes no-op undo and
        refuses anything that would change a target.
        """
        if not base.is_dir():
            return
        for tx_dir in base.iterdir():
            if _canonical_transaction_id(tx_dir.name) is None:
                continue
            try:
                metadata = tx_dir.lstat()
            except OSError:
                continue
            if (
                not stat.S_ISDIR(metadata.st_mode)
                or stat.S_ISLNK(metadata.st_mode)
                or getattr(metadata, "st_file_attributes", 0) & _REPARSE_POINT
            ):
                continue
            marker = tx_dir / _WRITES_RESUMED_MARKER
            if not any(tx_dir.glob("journal.quarantined*.json")):
                continue
            if marker.exists() or marker.is_symlink():
                # A previous rename may have succeeded before directory sync failed.
                fsync_directory(tx_dir)
            else:
                durable_atomic_write(marker, b"writes resumed after quarantine\n")

    @staticmethod
    def _is_protected_target(relative: str) -> bool:
        """Return whether a path is engine-owned lock/recovery state."""
        parts = [part.casefold() for part in PurePosixPath(relative).parts]
        return bool(parts) and (
            parts[0] == ".comic-sol.lock" or parts[:2] == ["logs", "transactions"]
        )

    def _validated_target(self, relative: str) -> tuple[str, Path, bool]:
        """Canonicalize a transaction target and reject unsafe destinations.

        Returns ``(relative, resolved, exists)``. Protected engine paths and
        existing non-regular targets (directories, FIFOs, devices) are
        refused at staging time, while the caller can still fix them,
        instead of surfacing as a wedged rollback at commit/recovery time.
        """
        if Path(relative).is_absolute():
            raise ValueError("transaction target requires a relative path")
        resolved = contained_project_path(self.project_dir, relative)
        if resolved.resolve() == self.project_dir.resolve():
            raise ValueError(f"path '{relative}' resolves to the project root")
        canonical = resolved.relative_to(self.project_dir.resolve()).as_posix()
        if self._is_protected_target(canonical):
            raise ValueError(f"path '{relative}' is protected engine state")
        try:
            metadata = resolved.lstat()
        except FileNotFoundError:
            return canonical, resolved, False
        if not stat.S_ISREG(metadata.st_mode) or (
            getattr(metadata, "st_file_attributes", 0) & _REPARSE_POINT
        ):
            raise ValueError(f"path '{relative}' must be a regular file")
        return canonical, resolved, True

    def _restage_bytes(self, existing: dict, payload: bytes) -> None:
        """Coalesce a repeated replacement into its existing journal entry.

        Keeps the first backup (the pre-transaction bytes) and publishes
        only the last payload, so recovery has one unambiguous replacement
        to undo instead of reporting a false conflict on the intermediate
        bytes. The new payload goes to a fresh staged path and the entry
        is updated only after that write succeeds: a restage that fails
        after its rename must leave the previous staged payload (and the
        digest recorded for it) as what a later commit publishes.
        """
        assert self._dir is not None
        suffix = 2
        while True:
            staged_name = f"staged-r{suffix:03d}"
            evidence_name = f"evidence-r{suffix:03d}"
            if not (self._dir / staged_name).exists() and not (self._dir / evidence_name).exists():
                break
            suffix += 1
        updated = dict(existing)
        updated["staged"] = f"logs/transactions/{self._id}/{staged_name}"
        updated["staged_sha256"] = hashlib.sha256(payload).hexdigest()
        if existing.get("backup") is None:
            updated["evidence"] = f"logs/transactions/{self._id}/{evidence_name}"
        self._check_journal_limits(
            [updated if entry is existing else entry for entry in self._journal]
        )
        durable_atomic_write(self._dir / staged_name, payload)
        if existing.get("backup") is None:
            durable_atomic_write(self._dir / evidence_name, payload)
        existing.update(updated)

    def stage_bytes(self, relative: str, payload: bytes) -> None:
        """Back up old destination (if any) and store staged payload under the
        transaction directory, recording an entry in the in-memory journal."""
        if self._dir is None:
            raise RuntimeError("transaction not started")
        # Reject traversal and use one canonical path for validation and publication.
        relative, _resolved, exists = self._validated_target(relative)
        if any(
            entry.get("operation") == "append" and entry.get("path") == relative
            for entry in self._journal
        ):
            raise ValueError("cannot mix append and replacement for one path")
        existing = next(
            (entry for entry in self._journal if entry.get("path") == relative),
            None,
        )
        if existing is not None:
            self._restage_bytes(existing, payload)
            return
        index = len(self._journal) + 1
        backup_name = f"backup-{index:03d}"
        staged_name = f"staged-{index:03d}"
        evidence_name = f"evidence-{index:03d}"
        backup_path = self._dir / backup_name
        staged_path = self._dir / staged_name
        backup_payload = read_contained_bytes(self.project_dir, relative) if exists else None
        entry = {
            "path": relative,
            "backup": (f"logs/transactions/{self._id}/{backup_name}" if exists else None),
            "staged": f"logs/transactions/{self._id}/{staged_name}",
            # Digests let guarded replay distinguish the bytes this
            # transaction published from intervening newer commits.
            "backup_sha256": (
                hashlib.sha256(backup_payload).hexdigest() if backup_payload is not None else None
            ),
            "staged_sha256": hashlib.sha256(payload).hexdigest(),
        }
        if not exists:
            # A create has no backup, and commit moves the staged file into
            # place, so an independent evidence copy is the only
            # corroboration that survives the rename for recovery to undo
            # the creation after a crash. Without it, recovery must refuse
            # to delete on the journal's claim alone (crafted journals
            # supplied with a copied project have neither file).
            entry["evidence"] = f"logs/transactions/{self._id}/{evidence_name}"
        self._check_journal_limits([*self._journal, entry])
        if backup_payload is not None:
            durable_atomic_write(backup_path, backup_payload)
        durable_atomic_write(staged_path, payload)
        if not exists:
            durable_atomic_write(self._dir / evidence_name, payload)
        self._journal.append(entry)

    @staticmethod
    def _jsonl_append_position(handle: BinaryIO) -> tuple[int, int, bytes]:
        """Return ``(original_size, safe_append_offset, torn_tail)``.

        Only bytes after the final newline are inspected. A valid unterminated
        final JSON object gets a separator; an invalid tail is discarded on
        publish. The common case reads one byte, not the whole log.
        """
        handle.seek(0, os.SEEK_END)
        original_size = handle.tell()
        if original_size == 0:
            return 0, 0, b""
        handle.seek(-1, os.SEEK_END)
        if handle.read(1) == b"\n":
            return original_size, original_size, b""
        cursor = original_size
        later_chunks: list[bytes] = []
        while cursor:
            size = min(64 * 1024, cursor)
            cursor -= size
            handle.seek(cursor)
            chunk = handle.read(size)
            newline = chunk.rfind(b"\n")
            if newline >= 0:
                tail = chunk[newline + 1 :] + b"".join(reversed(later_chunks))
                safe_offset = cursor + newline + 1
                try:
                    json.loads(tail)
                except (json.JSONDecodeError, UnicodeDecodeError):
                    return original_size, safe_offset, tail
                return original_size, original_size, b""
            later_chunks.append(chunk)
        tail = b"".join(reversed(later_chunks))
        try:
            json.loads(tail)
        except (json.JSONDecodeError, UnicodeDecodeError):
            return original_size, 0, tail
        return original_size, original_size, b""

    def append_bytes(
        self,
        relative: str,
        payload: bytes,
        *,
        repair_torn_jsonl: bool = False,
    ) -> None:
        """Journal an append without copying the existing destination."""
        if self._dir is None:
            raise RuntimeError("transaction not started")
        if not isinstance(payload, bytes):
            raise TypeError("append_bytes payload must be bytes")
        relative, _resolved, exists = self._validated_target(relative)
        existing = next(
            (
                entry
                for entry in self._journal
                if entry.get("operation") == "append" and entry.get("path") == relative
            ),
            None,
        )
        if existing is not None:
            merged = dict(existing)
            merged["payload"] = base64.b64encode(
                base64.b64decode(existing["payload"], validate=True) + payload
            ).decode("ascii")
            self._check_journal_limits(
                [merged if entry is existing else entry for entry in self._journal]
            )
            existing["payload"] = merged["payload"]
            return
        if any(entry.get("path") == relative for entry in self._journal):
            raise ValueError("cannot mix append and replacement for one path")
        original_size = 0
        repair_size = 0
        append_payload = payload
        original_tail = b""
        if exists:
            flags = os.O_RDONLY
            with open_contained(self.project_dir, relative, flags=flags) as handle:
                original_size = handle.seek(0, os.SEEK_END)
                repair_size = original_size
                if repair_torn_jsonl:
                    original_size, repair_size, original_tail = self._jsonl_append_position(handle)
                    if repair_size == original_size and original_size:
                        handle.seek(-1, os.SEEK_END)
                        if handle.read(1) != b"\n":
                            append_payload = b"\n" + payload
        entry = {
            "operation": "append",
            "path": relative,
            "original_exists": exists,
            "original_size": original_size,
            "repair_size": repair_size,
            "original_tail": base64.b64encode(original_tail).decode("ascii"),
            "payload": base64.b64encode(append_payload).decode("ascii"),
        }
        self._check_journal_limits([*self._journal, entry])
        self._journal.append(entry)

    def _apply_append(self, entry: dict) -> None:
        """Apply one journalled append and persist its bytes."""
        destination = contained_project_path(self.project_dir, entry["path"])
        try:
            metadata = destination.lstat()
        except FileNotFoundError:
            metadata = None
        if metadata is not None and not stat.S_ISREG(metadata.st_mode):
            raise ValueError(f"path '{entry['path']}' must be a regular file")
        if metadata is not None and metadata.st_size < entry["repair_size"]:
            raise ValueError("append journal refers to a missing log prefix")
        destination.parent.mkdir(parents=True, exist_ok=True)
        payload = base64.b64decode(entry["payload"], validate=True)
        with open_contained(
            self.project_dir,
            entry["path"],
            flags=os.O_RDWR | os.O_CREAT,
            mode=0o600,
        ) as handle:
            handle.seek(entry["repair_size"])
            handle.truncate()
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())
        fsync_directory(destination.parent)

    def _rollback_append(self, entry: dict, *, writes_resumed: bool = False) -> None:
        """Restore one append target to its exact pre-transaction bytes.

        Guarded replay: the bytes after ``repair_size`` must be a prefix of
        the recorded payload (applied or partially applied) or of the
        original tail (not yet applied, already rolled back, or partially
        rolled back). Anything else is intervening newer work, which is
        preserved and reported instead of truncated away.

        After writes have resumed beside a quarantined journal, content
        alone cannot distinguish this transaction's append from a later
        commit of identical bytes, so replay then only completes undo
        that is provably not over newer work and refuses the rest.
        """
        destination = contained_project_path(self.project_dir, entry["path"])
        payload = base64.b64decode(entry["payload"], validate=True)
        if entry["original_exists"]:
            try:
                metadata = destination.lstat()
            except FileNotFoundError as error:
                raise ValueError(
                    "append journal target is missing; refusing to recreate it"
                ) from error
            if not stat.S_ISREG(metadata.st_mode):
                raise ValueError(f"path '{entry['path']}' must be a regular file")
            if metadata.st_size < entry["repair_size"]:
                raise ValueError("append journal refers to a missing log prefix")
            original_tail = base64.b64decode(entry["original_tail"], validate=True)
            suffix_size = metadata.st_size - entry["repair_size"]
            if suffix_size > max(len(payload), len(original_tail)):
                raise ValueError(
                    f"append target '{entry['path']}' changed since the "
                    "transaction; refusing to roll back over newer work"
                )
            with open_contained(
                self.project_dir,
                entry["path"],
                flags=os.O_RDWR | os.O_CREAT,
                mode=0o600,
            ) as handle:
                handle.seek(entry["repair_size"])
                suffix = handle.read(suffix_size)
                if writes_resumed:
                    if suffix == original_tail:
                        return
                    # Only an already-restored tail is a no-op. A strict
                    # prefix of the tail (or of the payload) can equally be
                    # a later repair/append of those bytes, so restoring
                    # the tail over it would corrupt newer work.
                    raise ValueError(
                        f"append target '{entry['path']}' cannot be rolled "
                        "back after writes resumed beside its quarantined "
                        "journal; refusing to truncate possibly newer work"
                    )
                if not (payload.startswith(suffix) or original_tail.startswith(suffix)):
                    raise ValueError(
                        f"append target '{entry['path']}' changed since the "
                        "transaction; refusing to roll back over newer work"
                    )
                handle.truncate(entry["repair_size"])
                handle.seek(entry["repair_size"])
                handle.write(original_tail)
                handle.truncate(entry["original_size"])
                handle.flush()
                os.fsync(handle.fileno())
        else:
            try:
                metadata = destination.lstat()
            except FileNotFoundError:
                metadata = None
            if metadata is not None:
                if not stat.S_ISREG(metadata.st_mode):
                    raise ValueError(f"path '{entry['path']}' must be a regular file")
                if writes_resumed:
                    raise ValueError(
                        f"append target '{entry['path']}' cannot be rolled "
                        "back after writes resumed beside its quarantined "
                        "journal; refusing to delete possibly newer work"
                    )
                if metadata.st_size > len(payload):
                    raise ValueError(
                        f"append target '{entry['path']}' changed since the "
                        "transaction; refusing to roll back over newer work"
                    )
                current = read_contained_bytes(
                    self.project_dir, entry["path"], max_bytes=len(payload)
                )
                if not payload.startswith(current):
                    raise ValueError(
                        f"append target '{entry['path']}' changed since the "
                        "transaction; refusing to roll back over newer work"
                    )
                remove_contained(self.project_dir, entry["path"])
        if destination.parent.is_dir():
            fsync_directory(destination.parent)

    def _contained_sha256(self, relative: str) -> str | None:
        """SHA-256 of a contained regular file, or None when absent."""
        try:
            with open_contained(self.project_dir, relative, flags=os.O_RDONLY) as handle:
                digest = hashlib.sha256()
                for chunk in iter(lambda: handle.read(1024 * 1024), b""):
                    digest.update(chunk)
                return digest.hexdigest()
        except FileNotFoundError:
            return None

    @classmethod
    def _validate_journal_entry(cls, entry: object, tid: int) -> dict:
        """Schema-validate one journal entry before recovery acts on it.

        Port of the Rust recovery guards: protected targets are refused,
        ``backup``/``staged`` must be ``backup-*``/``staged-*`` files inside
        this transaction's own directory, and append sizes must be
        non-negative integers consistent with the recorded tail. A journal
        that fails validation is never partially acted on.
        """
        if not isinstance(entry, dict):
            raise ValueError("journal entry is not an object")
        operation = entry.get("operation")
        if operation not in (None, "append"):
            raise ValueError(f"journal entry has unknown operation {operation!r}")
        path = entry.get("path")
        if not isinstance(path, str):
            raise ValueError("journal entry path is not a string")
        # One canonical lexical spelling; rejects absolute/traversal/alias
        # forms that contained_project_path would otherwise normalize away.
        normalized_project_relative_path(path)
        if cls._is_protected_target(path):
            raise ValueError(f"recovery target '{path}' is protected engine state")
        if operation == "append":
            cls._validate_append_entry(entry)
        else:
            cls._validate_replace_entry(entry, tid)
        return entry

    @staticmethod
    def _validate_append_entry(entry: dict) -> None:
        original_exists = entry.get("original_exists")
        if not isinstance(original_exists, bool):
            raise ValueError("append journal original_exists is not a boolean")
        sizes = {}
        for field in ("original_size", "repair_size"):
            value = entry.get(field)
            if not isinstance(value, int) or isinstance(value, bool) or value < 0:
                raise ValueError(f"append journal {field} is not a non-negative integer")
            sizes[field] = value
        # Omitted is not empty: a missing tail/payload must not validate
        # as an empty append whose rollback truncates the log.
        for field in ("original_tail", "payload"):
            if field not in entry:
                raise ValueError(f"append journal is missing its {field} field")
        tail_text = entry["original_tail"]
        payload_text = entry["payload"]
        if not isinstance(tail_text, str) or not isinstance(payload_text, str):
            raise ValueError("append journal tail/payload is not a string")
        try:
            tail = base64.b64decode(tail_text, validate=True)
            base64.b64decode(payload_text, validate=True)
        except ValueError as error:
            raise ValueError("append journal tail/payload is not valid base64") from error
        if original_exists:
            if sizes["original_size"] - sizes["repair_size"] != len(tail):
                raise ValueError("append journal sizes do not match the recorded tail")
        elif sizes["original_size"] or sizes["repair_size"] or tail:
            raise ValueError("append journal for a new file must record empty original state")

    @staticmethod
    def _is_transaction_member(value: str, tid: int, prefix: str) -> bool:
        parts = PurePosixPath(value).parts
        return (
            len(parts) == 4
            and parts[0].casefold() == "logs"
            and parts[1].casefold() == "transactions"
            and parts[2] == str(tid)
            and parts[3].startswith(prefix)
            and normalized_project_relative_path(value) == value
        )

    @classmethod
    def _validate_replace_entry(cls, entry: dict, tid: int) -> None:
        for field, prefix in (("backup", "backup-"), ("staged", "staged-")):
            # Omitted is not explicit null: only a present ``backup: null``
            # means "the target did not exist" (create-undo). An omitted
            # backup key is a malformed journal, never a delete instruction.
            if field not in entry:
                raise ValueError(f"journal entry is missing its {field} field")
            value = entry[field]
            if value is None:
                if field == "staged":
                    raise ValueError("journal entry is missing its staged path")
                continue
            if not isinstance(value, str):
                raise ValueError(f"journal entry {field} is not a string")
            if not cls._is_transaction_member(value, tid, prefix):
                raise ValueError(f"recovery {field} '{value}' is outside its transaction directory")
        evidence = entry.get("evidence")
        if evidence is not None and not (
            isinstance(evidence, str) and cls._is_transaction_member(evidence, tid, "evidence-")
        ):
            raise ValueError(f"recovery evidence '{evidence}' is outside its transaction directory")
        for field in ("backup_sha256", "staged_sha256"):
            value = entry.get(field)
            if value is not None and not (
                isinstance(value, str)
                and len(value) == 64
                and all(character in "0123456789abcdef" for character in value)
            ):
                raise ValueError(f"journal entry {field} is not a SHA-256 digest")

    def _rollback_entry(
        self,
        entry: dict,
        *,
        writes_resumed: bool = False,
    ) -> None:
        """Roll back one validated journal entry (replace or append).

        Guarded replay for replacements: when the journal records digests
        (every journal this writer produces), the current target must hold
        either the staged bytes this transaction published or the backup
        bytes it captured, and the backup itself is verified against its
        recorded digest before it is installed. Anything else is
        intervening newer work, a missing/damaged backup, or incomplete
        evidence, and is preserved and reported. A create-undo
        (``backup: null``) deletes only bytes matching the staged digest
        and only when a staged or evidence file still corroborates the
        journal (the evidence copy survives commit moving the staged file
        into place); a supplied journal alone never deletes a file.
        After writes resumed beside a quarantined journal, replay only
        completes undo that changes no target bytes and refuses the rest,
        including identical later bytes and digestless legacy entries
        whose destination cannot be verified. Legacy journals without
        digests keep the previous behaviour only before writes resume,
        since their provenance cannot be checked.
        """
        if entry.get("operation") == "append":
            self._rollback_append(entry, writes_resumed=writes_resumed)
            return
        dest = contained_project_path(self.project_dir, entry["path"])
        try:
            metadata = dest.lstat()
        except FileNotFoundError:
            metadata = None
        if metadata is not None and not stat.S_ISREG(metadata.st_mode):
            raise ValueError(f"path '{entry['path']}' must be a regular file")
        backup_path = entry.get("backup")
        staged_sha256 = entry.get("staged_sha256")
        backup_sha256 = entry.get("backup_sha256")
        current_sha256 = self._contained_sha256(entry["path"]) if metadata is not None else None
        if backup_path:
            if backup_sha256 is not None and current_sha256 == backup_sha256:
                # Already restored; a missing/damaged backup is irrelevant.
                return
            backup = contained_project_path(self.project_dir, backup_path)
            try:
                backup_metadata = backup.lstat()
            except FileNotFoundError as error:
                if backup_sha256 is None and not writes_resumed:
                    # Legacy journal: already restored by an earlier
                    # rollback attempt that crashed before cleanup.
                    return
                raise ValueError(
                    f"recovery backup '{backup_path}' is missing and the "
                    f"target '{entry['path']}' does not hold the original "
                    "bytes; refusing to treat it as restored"
                ) from error
            if not stat.S_ISREG(backup_metadata.st_mode):
                raise ValueError(f"recovery backup '{backup_path}' is not a regular file")
            actual_backup_sha256 = self._contained_sha256(backup_path)
            if backup_sha256 is not None and actual_backup_sha256 != backup_sha256:
                raise ValueError(
                    f"recovery backup '{backup_path}' does not match its "
                    "recorded digest; refusing to install damaged bytes"
                )
            if writes_resumed:
                if current_sha256 == actual_backup_sha256:
                    # Already restored; replay is a no-op.
                    return
                raise ValueError(
                    f"recovery target '{entry['path']}' cannot be rolled "
                    "back after writes resumed beside its quarantined "
                    "journal; refusing to undo possibly newer work"
                )
            if metadata is not None and staged_sha256 is not None:
                if current_sha256 not in (staged_sha256, actual_backup_sha256):
                    raise ValueError(
                        f"recovery target '{entry['path']}' changed since the "
                        "transaction; refusing to roll back over newer work"
                    )
            replace_contained(self.project_dir, backup_path, entry["path"])
            fsync_directory(dest.parent)
        elif metadata is not None:
            if writes_resumed:
                raise ValueError(
                    f"recovery target '{entry['path']}' cannot be deleted "
                    "after writes resumed beside its quarantined journal; "
                    "refusing to delete possibly newer work"
                )
            corroboration_sha256 = None
            for field in ("staged", "evidence"):
                relative = entry.get(field)
                if not relative:
                    continue
                candidate = contained_project_path(self.project_dir, relative)
                try:
                    candidate_metadata = candidate.lstat()
                except FileNotFoundError:
                    continue
                if stat.S_ISREG(candidate_metadata.st_mode):
                    corroboration_sha256 = self._contained_sha256(relative)
                    break
            if corroboration_sha256 is None:
                raise ValueError(
                    f"recovery staged/evidence file for '{entry['path']}' "
                    "is missing; refusing to delete it on the journal's "
                    "claim alone"
                )
            if staged_sha256 is not None and corroboration_sha256 != staged_sha256:
                raise ValueError(
                    f"recovery staged/evidence file for '{entry['path']}' "
                    "does not match its recorded digest; refusing to "
                    "delete on uncorroborated evidence"
                )
            expected_sha256 = staged_sha256 or corroboration_sha256
            if expected_sha256 is not None and current_sha256 != expected_sha256:
                raise ValueError(
                    f"recovery target '{entry['path']}' changed since the "
                    "transaction; refusing to delete newer work"
                )
            remove_contained(self.project_dir, entry["path"])
            if dest.parent.is_dir():
                fsync_directory(dest.parent)

    def _rollback_published(self, published: list[dict]) -> list[str]:
        """Best-effort rollback of published entries, newest first."""
        errors: list[str] = []
        for entry in reversed(published):
            try:
                self._rollback_entry(entry)
            except Exception as error:
                errors.append(f"{entry.get('path')}: {error}")
        return errors

    def commit(self) -> None:
        """Durably write the canonical journal, then atomically replace each
        target. On any replace failure, restore backups in reverse order."""
        if self._dir is None:
            raise RuntimeError("transaction not started")
        if self._phase != "staging":
            raise RuntimeError("transaction already committed or rolling back")
        self._phase = "publishing"
        self._write_journal()
        published: list[dict] = []
        try:
            for entry in self._journal:
                if entry.get("operation") == "append":
                    # Record before applying: an append can fail after a
                    # partial write, and that partial state must roll back.
                    published.append(entry)
                    self._apply_append(entry)
                    continue
                dest = contained_project_path(self.project_dir, entry["path"])
                staged = contained_project_path(self.project_dir, entry["staged"], must_exist=True)
                if os.name == "nt" or not _HAS_NOFOLLOW:
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    os.replace(staged, dest)
                else:
                    replace_contained(self.project_dir, entry["staged"], entry["path"])
                # Record only after the rename actually happened (so a
                # failed rename never rolls back over whatever is there
                # now, e.g. a nested transaction's newer commit), but
                # before the directory fsync (so an fsync failure still
                # rolls back the completed rename).
                published.append(entry)
                fsync_directory(dest.parent)
            self._phase = "committed"
            self._write_journal()
            self._cleanup()
        except BaseException as publish_error:
            # Best-effort per entry: one failing rollback must not abandon
            # the remaining entries or destroy the journal/backups that a
            # later recover() needs to finish the job.
            rollback_errors = self._rollback_published(published)
            if rollback_errors:
                self._rollback_incomplete = True
                self._phase = "publishing"
                try:
                    self._write_journal()
                except Exception as error:
                    rollback_errors.append(f"journal rewrite failed: {error}")
                raise ProjectRecoveryError(rollback_errors) from publish_error
            self._phase = "rolled_back"
            self._write_journal()
            raise

    def _journal_document(self, targets: list[dict], phase: str | None = None) -> dict:
        return {
            "schema_version": self.JOURNAL_SCHEMA_VERSION,
            "operation": self.operation,
            "phase": self._phase if phase is None else phase,
            "targets": targets,
        }

    def _check_journal_limits(self, targets: list[dict]) -> None:
        """Enforce the recovery caps on a candidate journal.

        The writer must never produce a journal recovery cannot read:
        exceeding a cap is refused here, before any target is published,
        instead of quarantining without undo after a crash. Size is
        budgeted for the longest phase name (``rolled_back``) so a journal
        that fits while publishing can always record its rollback.
        """
        if len(targets) > MAX_JOURNAL_ENTRIES:
            raise InputResourceLimitError(
                f"the transaction journal entry limit of {MAX_JOURNAL_ENTRIES} "
                "entries; refusing to publish targets recovery could not "
                "roll back"
            )
        payload = canonical_json_bytes(self._journal_document(targets, phase="rolled_back"))
        if len(payload) > MAX_JOURNAL_BYTES:
            raise InputResourceLimitError(
                f"the transaction journal size limit of {MAX_JOURNAL_BYTES} "
                "bytes; refusing to publish targets recovery could not "
                "roll back"
            )
        stack: list[object] = [targets, self.operation]
        while stack:
            value = stack.pop()
            if isinstance(value, dict):
                stack.extend(value.values())
            elif isinstance(value, list):
                stack.extend(value)
            elif isinstance(value, str) and len(value) > MAX_JOURNAL_STRING_CHARS:
                raise InputResourceLimitError(
                    "the transaction journal string limit of "
                    f"{MAX_JOURNAL_STRING_CHARS} characters; refusing to "
                    "publish targets recovery could not roll back"
                )

    def _write_journal(self) -> None:
        """Persist the transaction journal in canonical JSON."""
        if self._dir is None:
            return
        self._check_journal_limits(self._journal)
        payload = canonical_json_bytes(self._journal_document(self._journal))
        durable_atomic_write(self._dir / "journal.json", payload)

    def _cleanup(self) -> None:
        """Remove completed transaction staging artifacts."""
        if self._dir is None:
            return
        try:
            metadata = self._dir.lstat()
        except OSError:
            return
        if (
            not stat.S_ISDIR(metadata.st_mode)
            or stat.S_ISLNK(metadata.st_mode)
            or getattr(metadata, "st_file_attributes", 0) & _REPARSE_POINT
        ):
            return
        try:
            children = list(self._dir.iterdir())
        except OSError:
            children = []
        for child in children:
            try:
                child.unlink()
            except OSError:
                pass
        parent = self._dir.parent
        try:
            self._dir.rmdir()
        except OSError:
            pass
        try:
            fsync_directory(parent)
        except OSError:
            # The journal phase is already terminal and durable; a cleanup
            # fsync failure must not turn a committed transaction into a
            # reported failure. Recovery cleans any residue later.
            pass
        self._dir = None
        self._unregister_active()

    def __exit__(self, exc_type, exc, traceback) -> None:
        """Commit or roll back the transaction on context exit."""
        try:
            if exc_type is None and self._phase == "staging":
                self.commit()
            elif (
                exc_type is not None
                and self._phase in ("staging", "publishing")
                and not self._rollback_incomplete
            ):
                self._phase = "rolled_back"
                self._write_journal()
            if self._phase in ("committed", "rolled_back") and not self._rollback_incomplete:
                self._cleanup()
        finally:
            self._unregister_active()
            lock = self._lock
            self._lock = None
            if lock is not None:
                lock.__exit__(exc_type, exc, traceback)

    @staticmethod
    def recover(project_dir: Path) -> None:
        """Roll back incomplete journals while holding the project lock.

        Journals roll back newest-first, so each rollback restores the state
        the next-older journal captured. Every journal is schema-validated
        before any of its entries is acted on; a journal that is corrupt,
        malformed, crafted, or only partially rolled back is quarantined
        (``journal.json`` renamed to ``journal.quarantined*.json``, backups
        preserved) and reported through one aggregated
        :class:`ProjectRecoveryError` after all other journals have been
        attempted. Quarantine is what keeps a bad journal from wedging the
        project forever while never deleting the evidence: renaming the
        quarantined file back to ``journal.json`` re-arms recovery manually,
        and replay is guarded per entry against intervening change. Once a
        project writes have resumed beside the quarantined journal
        (a later transaction or single-file publication), replay only
        completes no-op undo and refuses the rest, including a later
        commit of identical bytes. ``staging`` journals published
        nothing and terminal ``rolled_back``/``committed`` journals already
        finished, so those are only cleaned up, never replayed.
        """
        project_dir = Path(project_dir)
        if not project_dir.is_dir():
            return
        base = contained_project_path(project_dir, "logs/transactions")
        if not base.is_dir():
            return
        errors: list[str] = []
        limit_errors: list[InputResourceLimitError] = []
        # Only a caller already holding the lock can have a live transaction
        # in this thread; capture that before acquiring the lock ourselves.
        lock_held_before = ProjectLock._is_held(project_dir)
        with ProjectLock(project_dir):
            active = (
                ProjectTransaction._active_transaction_ids(project_dir)
                if lock_held_before
                else set()
            )
            for tid in ProjectTransaction._transaction_ids(base):
                if tid in active:
                    # Live journal of a transaction this thread is running;
                    # it is not crash debris.
                    continue
                try:
                    journal_errors, journal_limits = ProjectTransaction._recover_journal_dir(
                        project_dir, base, tid
                    )
                    errors.extend(journal_errors)
                    limit_errors.extend(journal_limits)
                except Exception as error:
                    # One directory's failure (e.g. a cleanup fsync) must
                    # not abort recovery of the remaining journals.
                    errors.append(f"transaction {tid}: recovery failed: {error}")
        if errors:
            raise ProjectRecoveryError(errors, limit_errors)

    @staticmethod
    def _transaction_ids(base: Path) -> list[int]:
        """Canonical numeric transaction IDs, newest first."""
        try:
            children = list(base.iterdir())
        except OSError as error:
            raise ProjectRecoveryError([f"cannot list transaction journals: {error}"]) from error
        ids = [
            value
            for entry in children
            if (value := _canonical_transaction_id(entry.name)) is not None
        ]
        return sorted(ids, reverse=True)

    @staticmethod
    def _recover_journal_dir(
        project_dir: Path, base: Path, tid: int
    ) -> tuple[list[str], list[InputResourceLimitError]]:
        """Recover one transaction directory, quarantining on failure."""
        tx_dir = base / str(tid)
        journal_path = tx_dir / "journal.json"
        try:
            metadata = tx_dir.lstat()
        except OSError:
            return [], []
        if (
            not stat.S_ISDIR(metadata.st_mode)
            or stat.S_ISLNK(metadata.st_mode)
            or getattr(metadata, "st_file_attributes", 0) & _REPARSE_POINT
        ):
            if journal_path.exists():
                return [
                    f"transaction {tid}: journal directory is not a "
                    "regular directory; refusing to act on it"
                ], []
            return [], []
        try:
            journal_metadata = journal_path.lstat()
        except FileNotFoundError:
            return ProjectTransaction._discard_unpublished(tx_dir, base), []
        except OSError as error:
            return [f"transaction {tid}: cannot inspect journal: {error}"], []
        if not stat.S_ISREG(journal_metadata.st_mode) or (
            getattr(journal_metadata, "st_file_attributes", 0) & _REPARSE_POINT
        ):
            # Present but not a regular file (directory, FIFO, symlink):
            # malformed, not missing. Report once and quarantine the node
            # aside, preserving whatever it contains.
            errors = [
                f"transaction {tid}: journal.json is not a regular file; refusing to act on it"
            ]
            quarantine_error = ProjectTransaction._quarantine_journal(project_dir, tx_dir, tid)
            if quarantine_error is not None:
                errors.append(quarantine_error)
            return errors, []
        errors, quarantine, limit_errors = ProjectTransaction._recover_one(project_dir, tx_dir, tid)
        if errors and quarantine:
            # Quarantine in place: evidence and backups stay, the journal
            # stops being retried on every later call.
            quarantine_error = ProjectTransaction._quarantine_journal(project_dir, tx_dir, tid)
            if quarantine_error is not None:
                errors.append(quarantine_error)
        return errors, limit_errors

    @staticmethod
    def _quarantine_journal(project_dir: Path, tx_dir: Path, tid: int) -> str | None:
        """Rename ``journal.json`` aside without following the node itself.

        The transaction directory was already validated as a regular
        contained directory; renaming the directory entry directly (via
        its parent descriptor where available) quarantines a symlink or
        reparse point as-is instead of resolving through it, which the
        contained-path validation would reject and wedge recovery.
        """
        try:
            quarantine_name = "journal.quarantined.json"
            suffix = 2
            while (tx_dir / quarantine_name).exists() or (tx_dir / quarantine_name).is_symlink():
                quarantine_name = f"journal.quarantined-{suffix}.json"
                suffix += 1
            if _HAS_NOFOLLOW:
                descriptor = os.open(tx_dir, os.O_RDONLY | _O_NOFOLLOW)
                try:
                    os.replace(
                        "journal.json",
                        quarantine_name,
                        src_dir_fd=descriptor,
                        dst_dir_fd=descriptor,
                    )
                finally:
                    os.close(descriptor)
            else:
                os.replace(tx_dir / "journal.json", tx_dir / quarantine_name)
            fsync_directory(tx_dir)
        except OSError as error:
            return f"transaction {tid}: could not quarantine journal: {error}"
        return None

    @staticmethod
    def _discard_unpublished(tx_dir: Path, base: Path) -> list[str]:
        """Remove a journal-less transaction dir holding only journal temps."""
        try:
            all_children_are_temps = True
            for child in tx_dir.iterdir():
                if not _is_journal_temp_file(child):
                    all_children_are_temps = False
                    break
        except OSError:
            return []
        if not all_children_are_temps:
            return []
        removed = False
        try:
            for child in tx_dir.iterdir():
                if not _is_journal_temp_file(child):
                    break
                child.unlink()
            else:
                tx_dir.rmdir()
                removed = True
        except OSError:
            return []
        if removed:
            try:
                fsync_directory(base)
            except OSError as error:
                return [f"transaction {tx_dir.name}: cleanup fsync failed: {error}"]
        return []

    @staticmethod
    def _load_journal(
        tx_dir: Path, tid: int
    ) -> tuple[dict | None, list[str], list[InputResourceLimitError]]:
        """Load and shape-check one journal document.

        Resource-limit failures keep their typed identity alongside the
        diagnostic text so aggregation cannot downgrade CS-SEC-002.
        """
        try:
            journal = loads_bounded_json(
                read_bytes_nofollow(tx_dir / "journal.json", max_bytes=MAX_JOURNAL_BYTES),
                source="journal.json",
                max_bytes=MAX_JOURNAL_BYTES,
                max_entries=MAX_JOURNAL_ENTRIES,
                max_string_chars=MAX_JOURNAL_STRING_CHARS,
            )
        except InputResourceLimitError as error:
            return (
                None,
                [f"transaction {tid}: journal exceeds a resource limit: {error}"],
                [error],
            )
        except (json.JSONDecodeError, OSError, ValueError) as error:
            return None, [f"transaction {tid}: journal is unreadable or corrupt: {error}"], []
        if not isinstance(journal, dict):
            return None, [f"transaction {tid}: journal is not an object"], []
        version = journal.get("schema_version")
        if version is not None and version != ProjectTransaction.JOURNAL_SCHEMA_VERSION:
            return (
                None,
                [f"transaction {tid}: unsupported journal schema_version {version!r}"],
                [],
            )
        if journal.get("phase") not in ("staging", "publishing", "rolled_back", "committed"):
            return (
                None,
                [f"transaction {tid}: journal has unknown phase {journal.get('phase')!r}"],
                [],
            )
        if not isinstance(journal.get("targets"), list):
            return None, [f"transaction {tid}: journal targets is not a list"], []
        return journal, [], []

    @staticmethod
    def _cleanup_transaction_dir(tx_dir: Path) -> list[str]:
        try:
            children = list(tx_dir.iterdir())
        except OSError:
            children = []
        for child in children:
            try:
                child.unlink()
            except OSError:
                pass
        try:
            tx_dir.rmdir()
        except OSError:
            pass
        try:
            fsync_directory(tx_dir.parent)
        except OSError as error:
            return [f"transaction {tx_dir.name}: cleanup fsync failed: {error}"]
        return []

    @staticmethod
    def _recover_one(
        project_dir: Path, tx_dir: Path, tid: int
    ) -> tuple[list[str], bool, list[InputResourceLimitError]]:
        """Roll back one journal; return ``(failures, quarantine, limits)``.

        Schema validation of the whole journal happens before any entry is
        acted on, so a crafted or malformed journal changes nothing. Runtime
        failures are isolated per entry so the remaining entries still roll
        back. ``quarantine`` is False when undo succeeded and only cleanup
        failed: the journal may already be deleted, so quarantining it
        would be meaningless. Only ``publishing`` journals replay undo:
        ``staging`` published nothing and ``rolled_back``/``committed``
        are terminal, so those are cleaned up without touching targets.
        """
        journal, errors, limit_errors = ProjectTransaction._load_journal(tx_dir, tid)
        if journal is None:
            return errors, True, limit_errors
        if journal["phase"] == "publishing":
            try:
                entries = [
                    ProjectTransaction._validate_journal_entry(entry, tid)
                    for entry in journal["targets"]
                ]
            except ValueError as error:
                return [f"transaction {tid}: invalid journal: {error}"], True, limit_errors
            writes_resumed = (tx_dir / _WRITES_RESUMED_MARKER).exists()
            recovery = ProjectTransaction(project_dir, "recovery")
            for entry in reversed(entries):
                try:
                    recovery._rollback_entry(
                        entry,
                        writes_resumed=writes_resumed,
                    )
                except Exception as error:
                    errors.append(f"transaction {tid} target {entry['path']}: {error}")
            if errors:
                return errors, True, limit_errors
        return ProjectTransaction._cleanup_transaction_dir(tx_dir), False, limit_errors
