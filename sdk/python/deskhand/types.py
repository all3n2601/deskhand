"""Typed results. Each has ``from_dict`` for the daemon's JSON; unknown fields are ignored so a newer
daemon (additive protocol changes) does not break an older SDK."""
from __future__ import annotations

import base64
import dataclasses
import enum
from dataclasses import dataclass, field
from typing import Any, Dict, Iterator, List, Optional, Tuple, Union


def _opt_str(v: Any) -> Optional[str]:
    return v if isinstance(v, str) else None


@dataclass
class Bounds:
    """A rectangle in screen points."""
    x: int
    y: int
    w: int
    h: int

    @property
    def center(self) -> Tuple[int, int]:
        return (self.x + self.w // 2, self.y + self.h // 2)

    @classmethod
    def from_dict(cls, d: Dict[str, Any]) -> "Bounds":
        return cls(int(d["x"]), int(d["y"]), int(d["w"]), int(d["h"]))


@dataclass
class Node:
    """One element of an app's accessibility tree. ``id`` is a child-index path ("" is the root)."""
    id: str
    role: str
    title: str = ""
    value: Optional[str] = None
    children: List["Node"] = field(default_factory=list)
    collapsed: int = 0
    bounds: Optional[Bounds] = None
    note: Optional[str] = None

    @classmethod
    def from_dict(cls, d: Dict[str, Any]) -> "Node":
        return cls(
            id=str(d.get("id", "")),
            role=str(d.get("role", "")),
            title=str(d.get("title") or ""),
            value=_opt_str(d.get("value")),
            children=[cls.from_dict(c) for c in d.get("children") or []],
            collapsed=int(d.get("collapsed") or 0),
            bounds=Bounds.from_dict(d["bounds"]) if isinstance(d.get("bounds"), dict) else None,
            note=_opt_str(d.get("note")),
        )

    def walk(self) -> Iterator["Node"]:
        """This node and every descendant, depth first."""
        yield self
        for c in self.children:
            yield from c.walk()

    def find_all(self, role: Optional[str] = None, title: Optional[str] = None) -> List["Node"]:
        return [n for n in self.walk() if (role is None or n.role == role) and (title is None or n.title == title)]

    def find(self, role: Optional[str] = None, title: Optional[str] = None) -> Optional["Node"]:
        for n in self.walk():
            if (role is None or n.role == role) and (title is None or n.title == title):
                return n
        return None

    def find_by_id(self, node_id: str) -> Optional["Node"]:
        for n in self.walk():
            if n.id == node_id:
                return n
        return None


@dataclass
class Outcome:
    """What an action did and whether a read-back confirmed it (``verified``)."""
    summary: str
    verified: bool
    before: Optional[str] = None
    after: Optional[str] = None
    elapsed_ms: int = 0
    focus_stolen: bool = False
    healed_from: Optional[str] = None
    delivery: Optional[str] = None

    @classmethod
    def from_dict(cls, d: Dict[str, Any]) -> "Outcome":
        return cls(
            summary=str(d.get("summary", "")),
            verified=bool(d.get("verified", False)),
            before=_opt_str(d.get("before")),
            after=_opt_str(d.get("after")),
            elapsed_ms=int(d.get("elapsed_ms") or 0),
            focus_stolen=bool(d.get("focus_stolen", False)),
            healed_from=_opt_str(d.get("healed_from")),
            delivery=_opt_str(d.get("delivery")),
        )


@dataclass
class Image:
    """A window screenshot. ``origin_*`` is the window's top-left corner and ``*_pt`` its size in screen
    points; ``scale`` is picture pixels per point."""
    width_px: int
    height_px: int
    origin_x: float
    origin_y: float
    width_pt: float
    height_pt: float
    scale: float
    title: str
    png_b64: str

    @property
    def png(self) -> bytes:
        return base64.b64decode(self.png_b64)

    def save(self, path: str) -> None:
        with open(path, "wb") as f:
            f.write(self.png)

    @classmethod
    def from_dict(cls, d: Dict[str, Any]) -> "Image":
        return cls(
            width_px=int(d["width_px"]), height_px=int(d["height_px"]),
            origin_x=float(d["origin_x"]), origin_y=float(d["origin_y"]),
            width_pt=float(d["width_pt"]), height_pt=float(d["height_pt"]),
            scale=float(d["scale"]), title=str(d.get("title", "")), png_b64=str(d["png_b64"]),
        )


@dataclass
class Done:
    """Result of a capability that does something rather than returning data (clipboard write)."""
    summary: str
    verified: bool


class EventKind(str, enum.Enum):
    WINDOW_CREATED = "window_created"
    FOCUS_CHANGED = "focus_changed"
    VALUE_CHANGED = "value_changed"
    TITLE_CHANGED = "title_changed"
    ELEMENT_DESTROYED = "element_destroyed"
    OVERFLOW = "overflow"


@dataclass
class Event:
    """A change in an app. ``kind`` is an :class:`EventKind` (or the raw string for a kind newer than this
    SDK). ``overflow`` means ``dropped`` events were lost because the reader fell behind."""
    app: str
    kind: Union[EventKind, str]
    id: Optional[str] = None
    role: Optional[str] = None
    title: Optional[str] = None
    value: Optional[str] = None
    dropped: Optional[int] = None
    subscription: str = ""

    @classmethod
    def from_dict(cls, d: Dict[str, Any], subscription: str = "") -> "Event":
        raw = str(d.get("kind", ""))
        try:
            kind: Union[EventKind, str] = EventKind(raw)
        except ValueError:
            kind = raw
        dropped = d.get("dropped")
        return cls(app=str(d.get("app", "")), kind=kind, id=_opt_str(d.get("id")), role=_opt_str(d.get("role")),
                   title=_opt_str(d.get("title")), value=_opt_str(d.get("value")),
                   dropped=int(dropped) if isinstance(dropped, int) else None, subscription=subscription)


@dataclass
class Check:
    """One line of ``deskhand doctor``."""
    name: str
    ok: bool
    detail: str

    @classmethod
    def from_dict(cls, d: Dict[str, Any]) -> "Check":
        return cls(str(d.get("name", "")), bool(d.get("ok", False)), str(d.get("detail", "")))


@dataclass
class Metrics:
    """The daemon's counters (``crates/core/src/metrics.rs``). Missing counters read as 0."""
    reads: int = 0
    read_bytes: int = 0
    read_ms: int = 0
    actions: int = 0
    action_ms: int = 0
    unverified_actions: int = 0
    verify_failures: int = 0
    focus_steals: int = 0
    late_focus_steals: int = 0
    focus_restored: int = 0
    focus_restore_failures: int = 0
    policy_blocks: int = 0
    audit_failures: int = 0
    heals: int = 0
    heal_refusals: int = 0
    heal_reads: int = 0
    pixel_fallbacks: int = 0
    dialog_scoped: int = 0
    clipboard_reads: int = 0
    clipboard_writes: int = 0
    screenshots: int = 0

    @classmethod
    def from_dict(cls, d: Dict[str, Any]) -> "Metrics":
        known = {f.name for f in dataclasses.fields(cls)}
        return cls(**{k: int(v) for k, v in d.items() if k in known and isinstance(v, int)})


@dataclass
class ServerInfo:
    protocol_version: str
    server: str = ""
    version: str = ""

    @classmethod
    def from_dict(cls, d: Dict[str, Any]) -> "ServerInfo":
        return cls(str(d.get("protocol_version", "")), str(d.get("server", "")), str(d.get("version", "")))
