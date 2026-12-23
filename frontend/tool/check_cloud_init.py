"""Checks the app's cloud-init settings against cloud-init's own schema.

By hand, after a change of lib/features/cloud_init/data/settings.dart or a new
cloud-init release, in frontend/:

    dart run tool/dump_settings.dart | nix-shell \
        -p 'python3.withPackages (p: [ p.jsonschema p.pyyaml ])' \
        --run 'python3 tool/check_cloud_init.py'
"""

import json
import sys
import urllib.request

import jsonschema
import yaml

SCHEMA = (
    "https://raw.githubusercontent.com/canonical/cloud-init/main/"
    "cloudinit/config/schemas/schema-cloud-config-v1.json"
)


def refuse_old(what):
    """An error for what the schema marks as `deprecated` or `changed`."""

    def check(_validator, is_old, _instance, _schema):
        if is_old:
            yield jsonschema.ValidationError(f"is {what} in cloud-init")

    return check


Validator = jsonschema.validators.extend(
    jsonschema.Draft4Validator,
    {"deprecated": refuse_old("deprecated"), "changed": refuse_old("changed")},
)


def deprecated_keys(schema):
    """The keys at the top level that any part of the schema calls deprecated."""
    found = set()
    for part in schema["$defs"].values():
        for key, value in part.get("properties", {}).items():
            if key in schema["properties"] and any(
                rule.get("deprecated") for rule in [value, *value.get("allOf", [])]
            ):
                found.add(key)
    return found


def main():
    dump = json.load(sys.stdin)
    with urllib.request.urlopen(SCHEMA, timeout=60) as reply:
        schema = json.load(reply)
    known, current = set(dump["known"]), set(schema["properties"])
    deprecated = deprecated_keys(schema)
    validator = Validator(schema, format_checker=Validator.FORMAT_CHECKER)

    problems = [f"knownKeys has {key}" for key in sorted(known - current)]
    problems += [f"knownKeys lacks {key}" for key in sorted(current - known)]
    count = 0
    for key, texts in dump["texts"].items():
        if key not in current:
            problems.append(f"{key}: unknown")
        if key in deprecated:
            problems.append(f"{key}: deprecated")
        for text in texts:
            count += 1
            # As cloud-init reads it.
            values = yaml.safe_load(text)
            if list(values) != [key]:
                problems.append(f"{key}: has {list(values)}")
            for error in validator.iter_errors(values):
                problems.append(f"{key}: {error.json_path}: {error.message}")

    print("\n".join(problems))
    print(
        f"{len(dump['texts'])} settings, {count} texts, {len(known)} known keys "
        f"({len(deprecated)} deprecated): {len(problems)} problems"
    )
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
