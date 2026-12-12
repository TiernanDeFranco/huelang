"""Export the Hue grammar in the TextMate XML property-list format."""

import argparse
import json
from pathlib import Path
import plistlib
import uuid


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("output", type=Path)
grammar_path = Path(__file__).resolve().parent.parent / "syntaxes" / "hue.tmLanguage.json"
grammar = json.loads(grammar_path.read_text(encoding="utf-8"))
grammar.pop("$schema", None)
grammar["name"] = "Hue"
grammar["uuid"] = str(uuid.uuid5(uuid.NAMESPACE_URL, "source.hue"))
parser.parse_args().output.write_bytes(plistlib.dumps(grammar, sort_keys=False))
