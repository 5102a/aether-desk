from __future__ import annotations

from dataclasses import dataclass, field
from enum import Enum
import re
from typing import Any

_RELAY_SEPARATOR = re.compile(r"\r\n|[,;\r\n]")
_ASCII_LOWER = str.maketrans("ABCDEFGHIJKLMNOPQRSTUVWXYZ", "abcdefghijklmnopqrstuvwxyz")
_RELAY_ORIGIN = re.compile(r"^([A-Za-z][A-Za-z0-9+.-]*://)?([^/\\?#]+)")


def _relay_key(url: str) -> str:
    # Fold only the scheme and host. Leave further normalization to RelayUrl.
    match = _RELAY_ORIGIN.match(url)
    if not match:
        return url
    scheme, authority = match.groups("")
    userinfo, at, host = authority.rpartition("@")
    return (
        scheme.translate(_ASCII_LOWER)
        + userinfo + at
        + host.translate(_ASCII_LOWER)
        + url[match.end():]
    )


class AetherConnectionState(str, Enum):
    IDLE = "idle"
    CONNECTING = "connecting"
    CONNECTED = "connected"
    DISCONNECTED = "disconnected"
    ERROR = "error"


class AetherMouseButton(str, Enum):
    LEFT = "left"
    RIGHT = "right"
    MIDDLE = "middle"


@dataclass(frozen=True)
class AetherConnectTarget:
    host_id: str
    direct_addr: str = ""
    relay_url: str = ""
    relay_token: str = ""
    backup_relay_urls: tuple[str, ...] = ()
    backup_relay_tokens: tuple[str, ...] = ()
    quality_preset: str = "smooth"
    target_fps: int = 60
    view_only: bool = False
    initial_display_id: int | None = None
    privacy_screen_override: bool | None = None

    def __post_init__(self) -> None:
        if not self.host_id or not self.host_id.strip():
            raise ValueError("host_id must not be blank")
        if not (1 <= self.target_fps <= 240):
            raise ValueError(f"target_fps ({self.target_fps}) must be within 1..240")

        for value in (*self.backup_relay_urls, *self.backup_relay_tokens):
            if _RELAY_SEPARATOR.search(value):
                raise ValueError("each backup relay slot must contain a single URL or token")

    def _resolved_relay_pairs(self) -> list[tuple[str, str]]:
        # Pair before filtering: empty fields occupy a slot and CRLF is one separator.
        urls = _RELAY_SEPARATOR.split(self.relay_url)
        tokens = _RELAY_SEPARATOR.split(self.relay_token)
        has_primary = any(url.strip() for url in urls)
        shared = tokens[0].strip() if has_primary and len(tokens) == 1 else ""
        # Explicit backup tokens are positional, even a one-element tuple.
        backup_default = "" if self.backup_relay_tokens else shared
        seen: set[str] = set()
        ordered: list[tuple[str, str]] = []
        for group_urls, group_tokens, default in (
            (urls, tokens, shared),
            (self.backup_relay_urls, self.backup_relay_tokens, backup_default),
        ):
            for idx, raw_url in enumerate(group_urls):
                url = raw_url.strip()
                key = _relay_key(url)
                if not url or key in seen:
                    continue
                seen.add(key)
                token = group_tokens[idx].strip() if idx < len(group_tokens) else default
                ordered.append((url, token))
        return ordered

    def effective_relay_url_spec(self) -> str:
        return ",".join(url for url, _ in self._resolved_relay_pairs())

    def effective_relay_token_spec(self) -> str:
        pairs = self._resolved_relay_pairs()
        if not pairs:
            return ""
        if not self.backup_relay_tokens and not _RELAY_SEPARATOR.search(self.relay_token):
            return pairs[0][1]
        return ",".join(token for _, token in pairs)


@dataclass
class AetherStreamState:
    slot_id: str
    host_id: str = ""
    connection_state: AetherConnectionState = AetherConnectionState.IDLE
    host_name: str = ""
    host_os: str = ""
    codec: str = "h264"
    display_width: int = 1920
    display_height: int = 1080
    active_display_id: int = 0
    displays: list[Any] = field(default_factory=list)
    telemetry: Any = None
    quality_preset: str = "smooth"
    target_fps: int = 60
    view_only: bool = False
    privacy_active: bool = False
    host_notice: str | None = None
    last_error: str | None = None
    cursor_norm_x: float = 0.5
    cursor_norm_y: float = 0.5

    @property
    def is_connected(self) -> bool:
        return self.connection_state == AetherConnectionState.CONNECTED

    @property
    def aspect_ratio(self) -> float:
        return max(self.display_width, 1) / max(self.display_height, 1)


class AsciiKeyToHidMapper:
    """Map printable US-QWERTY ASCII chars (plus \\n, \\t) to (USB HID Page 0x07, shift)."""

    HID_LEFT_CTRL = 0xE0
    HID_LEFT_SHIFT = 0xE1
    HID_LEFT_ALT = 0xE2
    HID_LEFT_META = 0xE3

    _PUNCT: dict[str, tuple[int, bool]] = {
        "\n": (0x28, False),
        "\r": (0x28, False),
        "\t": (0x2B, False),
        " ": (0x2C, False),
        "-": (0x2D, False),
        "_": (0x2D, True),
        "=": (0x2E, False),
        "+": (0x2E, True),
        "[": (0x2F, False),
        "{": (0x2F, True),
        "]": (0x30, False),
        "}": (0x30, True),
        "\\": (0x31, False),
        "|": (0x31, True),
        ";": (0x33, False),
        ":": (0x33, True),
        "'": (0x34, False),
        '"': (0x34, True),
        "`": (0x35, False),
        "~": (0x35, True),
        ",": (0x36, False),
        "<": (0x36, True),
        ".": (0x37, False),
        ">": (0x37, True),
        "/": (0x38, False),
        "?": (0x38, True),
        "!": (0x1E, True),
        "@": (0x1F, True),
        "#": (0x20, True),
        "$": (0x21, True),
        "%": (0x22, True),
        "^": (0x23, True),
        "&": (0x24, True),
        "*": (0x25, True),
        "(": (0x26, True),
        ")": (0x27, True),
    }

    @classmethod
    def from_ascii_char(cls, ch: str) -> tuple[int, bool] | None:
        if len(ch) != 1:
            return None
        code = ord(ch)
        if 0x61 <= code <= 0x7A:
            return (0x04 + (code - 0x61), False)
        if 0x41 <= code <= 0x5A:
            return (0x04 + (code - 0x41), True)
        if 0x31 <= code <= 0x39:
            return (0x1E + (code - 0x31), False)
        if code == 0x30:
            return (0x27, False)
        return cls._PUNCT.get(ch)
