"""Make sure the radio has the shared "hone" channel."""

from __future__ import annotations

import base64
from typing import Any

DEFAULT_CHANNEL = "hone"
# Every bridge and radio must share one key or they cannot hear each other.
# "default" is Meshtastic's well-known key (0x01): the channel is public, which
# is fine because HONE readings are public data and every reading is signed.
DEFAULT_PSK = "default"


def psk_bytes(psk: str) -> bytes:
    """Same spellings as the meshtastic CLI: none, default, simple0-9, base64:..., 0x..."""
    p = psk.strip()
    if p == "none":
        return bytes([0])
    if p == "default":
        return bytes([1])
    if p.startswith("simple"):
        return bytes([int(p[6:]) + 1])
    if p.startswith("base64:"):
        return base64.b64decode(p[7:])
    if p.startswith("0x"):
        return bytes.fromhex(p[2:])
    raise ValueError("psk must be none, default, simpleN, base64:<key> or 0x<hex>")


class ChannelError(RuntimeError):
    pass


def ensure_channel(node: Any, name: str = DEFAULT_CHANNEL, psk: str = DEFAULT_PSK,
                   dry_run: bool = False) -> "tuple[int, str]":
    """Find or create the channel. Returns (index, what happened).

    `node` is a meshtastic.node.Node (interface.localNode) with channels loaded.
    """
    from meshtastic.protobuf import channel_pb2

    key = psk_bytes(psk)
    channels = list(node.channels or [])
    if not channels:
        raise ChannelError("radio did not report its channels")
    for ch in channels:
        if ch.role != channel_pb2.Channel.Role.DISABLED and ch.settings.name == name:
            if bytes(ch.settings.psk) == key:
                return ch.index, "present"
            if dry_run:
                return ch.index, "key differs (dry run, not changed)"
            ch.settings.psk = key
            node.writeChannel(ch.index)
            return ch.index, "key updated"
    free = next((c for c in channels
                 if c.index > 0 and c.role == channel_pb2.Channel.Role.DISABLED), None)
    if free is None:
        raise ChannelError("all 7 secondary channel slots are in use; free one in the Meshtastic app")
    if dry_run:
        return free.index, "would add (dry run)"
    free.settings.Clear()
    free.settings.name = name
    free.settings.psk = key
    free.role = channel_pb2.Channel.Role.SECONDARY
    node.writeChannel(free.index)
    return free.index, "added"
