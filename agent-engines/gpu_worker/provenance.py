from __future__ import annotations

import hashlib
from pathlib import Path


def weights_hash(path: str | None) -> str | None:
    if not path:
        return None
    weights_path = Path(path)
    if not weights_path.is_file():
        return None
    digest = hashlib.sha256()
    with weights_path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()
