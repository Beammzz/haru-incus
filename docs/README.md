# docs: rules

Read `INDEX.md` first. Open a doc only if its summary line is relevant.

## Folders (= `type`)
| Folder        | type      | Holds                                   |
|---------------|-----------|-----------------------------------------|
| `specs/`      | spec      | what a feature does and how it's built  |
| `decisions/`  | decision  | one choice, with its options and reason |
| `guides/`     | guide     | step-by-step how-to (run, deploy, test) |
| `reference/`  | reference | facts: hosts, APIs, ports, config keys  |
| `plans/`      | plan      | step-by-step build plan for one phase   |

## New doc
1. `cp docs/_TEMPLATE.md docs/<folder>/<id>.md`
2. File name = `id` = `<type>-<topic>`, lowercase, hyphens (e.g. `spec-host-list`).
3. Fill in the frontmatter and delete any section you don't need.
4. Run `docs/index.sh` to rebuild `INDEX.md`. Never edit `INDEX.md` by hand.

## Frontmatter (each key on one line, so it can be grepped)
- `id`: same as the file name without `.md`
- `type`: spec | decision | guide | reference | plan
- `status`: draft | active | done | superseded
- `tags`: `[a, b]`, lowercase, reuse existing tags (see INDEX.md)
- `updated`: YYYY-MM-DD, change it on every edit
- `summary`: one sentence, at most 120 characters. It is copied into INDEX.md.

## Writing
- One topic per doc. Over ~150 lines: split it (plans excepted: one plan per phase).
- Bullets over prose. No filler and no repeated text: link to the other doc instead.
- Put exact names in backticks (`incusd`, `/1.0/instances`, `:8443`) so grep finds them.
- Superseded docs: set `status: superseded` and link the replacement in `## See also`.
- Never put secrets (passwords, keys, tokens) in docs.

## Search
    grep -rl 'tags:.*incus-api' docs/      # by tag
    grep -r  '^status: draft' docs/        # by status
    grep -rn '/1.0/instances' docs/        # by exact name
