# SPDX-License-Identifier: AGPL-3.0-only
"""Teaches Schemathesis to send an extension: scan.sh gives this file to it."""

import json

import schemathesis


@schemathesis.serializer("application/wasm")
def wasm(_, value):
    """The OpenAPI document describes a file as a list of numbers."""
    if isinstance(value, bytes):
        return value
    data = getattr(value, "data", None)  # What Schemathesis makes for `format: binary`.
    if isinstance(data, bytes):
        return data
    if isinstance(value, list) and all(type(one) is int for one in value):
        return bytes(one % 256 for one in value)
    return json.dumps(value, default=str).encode()
