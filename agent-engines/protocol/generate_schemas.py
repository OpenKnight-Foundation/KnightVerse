from __future__ import annotations

import importlib.util
import json
import sys
from pathlib import Path

_MODULE_PATH = Path(__file__).resolve().parents[1] / "gpu_worker" / "protocol_models.py"
_SPEC = importlib.util.spec_from_file_location("_kw_protocol_models", _MODULE_PATH)
_models = importlib.util.module_from_spec(_SPEC)
sys.modules["_kw_protocol_models"] = _models
_SPEC.loader.exec_module(_models)

SCHEMAS = {
    "analysis": _models.AnalysisMessage,
    "nl_request": _models.NLRequestMessage,
    "nl_thinking": _models.NLThinkingMessage,
    "nl_complete": _models.NLCompleteMessage,
    "analysis_complete": _models.AnalysisCompleteMessage,
    "error": _models.ErrorMessage,
    "nl_error": _models.NLErrorMessage,
}


def main() -> None:
    target = Path(__file__).resolve().parent
    for name, model in SCHEMAS.items():
        schema = model.model_json_schema()
        (target / f"{name}.schema.json").write_text(
            json.dumps(schema, indent=2) + "\n", encoding="utf-8"
        )


if __name__ == "__main__":
    main()
