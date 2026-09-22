#!/usr/bin/env python3
"""Load the one user-facing Asterion graphics-stack catalogue.

The catalogue deliberately names complete tested paths and their supported
options.  It never exposes the pinned implementation revisions that make up a
path; those remain in runtime manifests and resolved launch identities.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
import tomllib


@dataclass(frozen=True)
class GraphicsOption:
    name: str
    label: str
    description: str
    kind: str
    default: bool | int
    values: tuple[int, ...] = ()
    restart_required: bool = True


@dataclass(frozen=True)
class GameBackend:
    """One complete launcher path selected by name or compatible components."""

    name: str
    label: str
    description: str
    graphics_profile: str
    host_vulkan_lane: str
    translator: str
    api_path: str
    transport: str
    transport_id: str
    host_driver: str
    host_target: str
    status: str
    backend: str
    option_names: tuple[str, ...]
    launchable: bool = True
    unavailable_reason: str | None = None


@dataclass(frozen=True)
class GraphicsCatalogue:
    default_backend: str
    backends: dict[str, GameBackend]
    options: dict[str, GraphicsOption]


def _fail(message: str) -> ValueError:
    return ValueError(f"invalid graphics catalogue: {message}")


def _require_string(table: dict[str, object], name: str) -> str:
    value = table.get(name)
    if not isinstance(value, str) or not value.strip():
        raise _fail(f"{name} must be a non-empty string")
    return value


def load_graphics_catalogue(path: Path) -> GraphicsCatalogue:
    """Parse a schema-v1 catalogue and reject ambiguous or inert choices."""

    with path.open("rb") as stream:
        data = tomllib.load(stream)
    if data.get("schema_version") != 1:
        raise _fail("schema_version must be 1")

    raw_options = data.get("options")
    if not isinstance(raw_options, dict) or not raw_options:
        raise _fail("options must be a non-empty table")
    options: dict[str, GraphicsOption] = {}
    for name, raw in raw_options.items():
        if not isinstance(name, str) or not isinstance(raw, dict):
            raise _fail("each option must be a named table")
        kind = _require_string(raw, "kind")
        default = raw.get("default")
        if kind == "integer":
            values = raw.get("values")
            if (
                not isinstance(default, int)
                or isinstance(default, bool)
                or not isinstance(values, list)
                or not values
                or any(not isinstance(value, int) or isinstance(value, bool) for value in values)
                or default not in values
            ):
                raise _fail(f"integer option {name} needs an allowed integer default")
            option_values = tuple(values)
        elif kind == "boolean":
            if not isinstance(default, bool):
                raise _fail(f"boolean option {name} needs a boolean default")
            option_values = ()
        else:
            raise _fail(f"option {name} has unsupported kind {kind!r}")
        options[name] = GraphicsOption(
            name=name,
            label=_require_string(raw, "label"),
            description=_require_string(raw, "description"),
            kind=kind,
            default=default,
            values=option_values,
            restart_required=raw.get("restart_required", True),
        )

    raw_stacks = data.get("stacks")
    if not isinstance(raw_stacks, list) or not raw_stacks:
        raise _fail("stacks must be a non-empty array")
    backends: dict[str, GameBackend] = {}
    for raw in raw_stacks:
        if not isinstance(raw, dict):
            raise _fail("each stack must be a table")
        name = _require_string(raw, "id")
        if name in backends:
            raise _fail(f"stack {name!r} appears more than once")
        status = _require_string(raw, "status")
        if status not in {"stable", "experimental", "diagnostic"}:
            raise _fail(f"stack {name} has unsupported status {status!r}")
        option_names = raw.get("options", [])
        if not isinstance(option_names, list) or any(
            not isinstance(option, str) or option not in options for option in option_names
        ):
            raise _fail(f"stack {name} references an unknown option")
        backends[name] = GameBackend(
            name=name,
            label=_require_string(raw, "label"),
            description=_require_string(raw, "description"),
            graphics_profile=_require_string(raw, "graphics_profile"),
            host_vulkan_lane=_require_string(raw, "host_vulkan_lane"),
            translator=_require_string(raw, "translator_label"),
            api_path=_require_string(raw, "translator"),
            transport=_require_string(raw, "transport_label"),
            transport_id=_require_string(raw, "transport"),
            host_driver=_require_string(raw, "host_driver"),
            host_target=_require_string(raw, "host_target"),
            status=status,
            backend=_require_string(raw, "backend"),
            option_names=tuple(option_names),
            launchable=raw.get("launchable", True),
            unavailable_reason=raw.get("unavailable_reason"),
        )

    default_backend = _require_string(data, "default_stack")
    if default_backend not in backends:
        raise _fail("default_stack must name a stack")
    return GraphicsCatalogue(default_backend, backends, options)


def resolve_component_stack(
    catalogue: GraphicsCatalogue, api_path: str, transport: str, host_target: str
) -> GameBackend:
    """Return the single complete stack matching a component-level choice."""

    matches = [
        backend
        for backend in catalogue.backends.values()
        if (backend.api_path, backend.transport_id, backend.host_target)
        == (api_path, transport, host_target)
    ]
    if len(matches) != 1:
        raise ValueError(
            "unsupported graphics component combination: "
            f"api path {api_path}, transport {transport}, host target {host_target}"
        )
    return matches[0]
