"""Checks the app's cloud-init settings against cloud-init's own sources.

By hand, after a change of lib/features/cloud_init/data/settings.dart or a new
cloud-init release, in frontend/:

    dart run tool/dump_settings.dart | nix-shell \
        -p 'python3.withPackages (p: [ p.jinja2 p.jsonschema p.pyyaml ])' \
        --run 'python3 tool/check_cloud_init.py'

It reads the schema, the modules and the template of cloud.cfg from GitHub, and
Debian's own cloud.cfg from its package. The modules are only parsed, never run.
"""

import ast
import json
import sys
import urllib.parse
import urllib.request

import jinja2
import jsonschema
import yaml

SOURCE = "https://raw.githubusercontent.com/canonical/cloud-init/"
SCHEMA = "cloudinit/config/schemas/schema-cloud-config-v1.json"

# The packages of Debian 12 and 13, which have a cloud.cfg of their own.
PACKAGED = "https://salsa.debian.org/cloud-team/cloud-init/-/raw/debian/"
DEBIAN = ["22.4.2-1+deb12u4", "25.1.4-1+deb13u1"]

# They take what is deprecated now.
OLDER = [version.split("-")[0] for version in DEBIAN]

# Texts in an old form on purpose, and the settings that an older one lacks.
OLD_FORMS = {"ansible"}  # `pull` as a list is refused before 25.2.
NOT_IN = {"22.4.2": {"ubuntu_pro"}}

# Where each system's cloud.cfg comes from: a variant of the template, or a
# version of Debian's package.
RED_HAT = ["fedora", "rhel"]  # Release 9, and 10.
SYSTEMS = {
    "Almalinux": RED_HAT,
    "Alpine": ["alpine"],
    "Archlinux": ["arch"],
    "Cachyos": ["arch"],
    "Centos": RED_HAT,
    "Debian": DEBIAN,
    "Devuan": DEBIAN,
    "Fedora": ["fedora"],
    "Freebsd": ["freebsd"],
    "Kali": DEBIAN,
    "Mint": ["ubuntu"],
    "Openeuler": ["openeuler"],
    "Opensuse": ["suse"],
    "Oracle": RED_HAT,
    "Rockylinux": RED_HAT,
    "Ubuntu": ["ubuntu"],
}

# openSUSE's package changes the name of the distro in it.
RENAMED = {"suse": "opensuse"}


def fetch(path, version="main", source=SOURCE):
    url = source + urllib.parse.quote(f"{version}/{path}")
    with urllib.request.urlopen(url, timeout=60) as reply:
        return reply.read().decode()


def refuse_old(what):
    """An error for what the schema marks as `deprecated` or `changed`."""

    def check(_validator, is_old, _instance, _schema):
        if is_old:
            yield jsonschema.ValidationError(f"is {what} in cloud-init")

    return check


Strict = jsonschema.validators.extend(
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


def value_of(node, names):
    """The value of the few kinds of expression that a list of distros uses."""
    match node:
        case ast.Constant():
            return node.value
        case ast.List():
            return [value_of(item, names) for item in node.elts]
        case ast.Dict():
            return {
                value_of(k, names): value_of(v, names)
                for k, v in zip(node.keys, node.values)
            }
        case ast.Name():
            return names[node.id]
        case ast.BinOp(op=ast.Add()):
            return value_of(node.left, names) + value_of(node.right, names)
        case ast.Call(func=ast.Name(id="list"), args=[items]):
            return list(value_of(items, names))
        case ast.Call(func=ast.Attribute(attr="keys", value=items)):
            return value_of(items, names)
        case ast.Call(func=ast.Attribute(attr="expand_osfamily"), args=[families]):
            return sum((names["OSFAMILIES"][f] for f in value_of(families, names)), [])
    raise ValueError(f"line {node.lineno}: can't read this expression")


def assigned(source, names):
    """The variables of a module that `value_of` can read, and its meta."""
    names = dict(names)
    meta = None
    for node in ast.parse(source).body:
        if isinstance(node, ast.Assign) and isinstance(node.targets[0], ast.Name):
            target = node.targets[0].id
        elif isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
            target = node.target.id
        else:
            continue
        if target == "meta":
            meta = node.value
            continue
        try:
            names[target] = value_of(node.value, names)
        except (KeyError, ValueError):
            pass  # Not one that is needed, or `distros_of` fails.
    return names, meta


def distros_of(module, names):
    """The distros that cloud-init runs a module on. It skips it on others."""
    names, meta = assigned(fetch(f"cloudinit/config/{module}.py"), names)
    for key, value in zip(meta.keys, meta.values):
        if key.value == "distros":
            return value_of(value, names)
    raise ValueError(f"{module}: no distros")


def config_of(origin, template):
    """The distro and the modules in the cloud.cfg of a system."""
    if origin in DEBIAN:
        text = fetch("debian/cloud.cfg", origin, PACKAGED)
    else:
        text = jinja2.Template(template).render(variant=origin)
    config = yaml.safe_load(text)
    modules = {
        "cc_" + name.replace("-", "_")
        for stage in ("init", "config", "final")
        for name in config[f"cloud_{stage}_modules"]
    }
    distro = config["system_info"]["distro"]
    return RENAMED.get(distro, distro), modules


def skipped(schema, dump):
    """Where the list and cloud-init differ in what a setting works on."""
    families, _ = assigned(fetch("cloudinit/distros/__init__.py"), {})
    names = {"ALL_DISTROS": "all", "OSFAMILIES": families["OSFAMILIES"]}
    template = fetch("config/cloud.cfg.tmpl").split("\n", 1)[1]
    origins = {origin for all_of in SYSTEMS.values() for origin in all_of}
    configs = {origin: config_of(origin, template) for origin in origins}
    if set(dump["image_systems"]) != set(SYSTEMS):
        yield "imageSystems and SYSTEMS differ"
        return
    distros = {}
    for key, offered in dump["systems"].items():
        # A key without a module is read by cloud-init itself.
        modules = [
            name
            for name, part in schema["$defs"].items()
            if name.startswith("cc_") and key in part.get("properties", {})
        ]
        for module in modules:
            if module not in distros:
                distros[module] = distros_of(module, names)
        for system in SYSTEMS:
            works = not modules or all(
                any(
                    module in listed
                    and ("all" in distros[module] or distro in distros[module])
                    for module in modules
                )
                for distro, listed in map(configs.get, SYSTEMS[system])
            )
            if works != (system in offered):
                yield f"{key}: {'runs' if works else 'is skipped'} on {system}"


def main():
    dump = json.load(sys.stdin)
    schema = json.loads(fetch(SCHEMA))
    known, current = set(dump["known"]), set(schema["properties"])
    deprecated = deprecated_keys(schema)
    checker = jsonschema.Draft4Validator.FORMAT_CHECKER
    strict = Strict(schema, format_checker=checker)
    plain = {
        version: jsonschema.Draft4Validator(
            json.loads(fetch(SCHEMA, version)), format_checker=checker
        )
        for version in ["main", *OLDER]
    }

    problems = [f"knownKeys has {key}" for key in sorted(known - current)]
    problems += [f"knownKeys lacks {key}" for key in sorted(current - known)]
    problems += skipped(schema, dump)
    count = 0
    for key, texts in dump["texts"].items():
        if key not in current:
            problems.append(f"{key}: unknown")
        if key in deprecated:
            problems.append(f"{key}: deprecated")
        validators = plain | ({} if key in OLD_FORMS else {"main": strict})
        for text in texts:
            count += 1
            # As cloud-init reads it.
            values = yaml.safe_load(text)
            if list(values) != [key]:
                problems.append(f"{key}: has {list(values)}")
            for version, validator in validators.items():
                if key in NOT_IN.get(version, ()):
                    continue
                for error in validator.iter_errors(values):
                    where = f"{key} in {version}: {error.json_path}"
                    problems.append(f"{where}: {error.message}")

    print("\n".join(problems))
    print(
        f"{len(dump['texts'])} settings on {len(SYSTEMS)} systems, {count} texts "
        f"in main, {', '.join(OLDER)}, {len(known)} known keys "
        f"({len(deprecated)} deprecated): {len(problems)} problems"
    )
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
