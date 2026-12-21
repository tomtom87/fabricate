"""MkDocs hook: rewrite relative links to repo files outside docs/ as GitHub links.

Documentation pages link to real repository files that live outside the docs
directory (flow test files, scripts, recipes, ...). Those targets are not
part of the built site, so MkDocs link validation reports them and the links
would be dead on the published site.

For every inline link or image in a page whose target is relative (no
scheme, not starting with "/", not a bare "#anchor"), the target is
resolved against the page's source directory:

- if the resolved path is inside docs/, the link is left unchanged;
- if it is outside docs/ but exists in the repository (the parent of
  docs_dir), it is rewritten to the GitHub blob URL (files) or tree URL
  (directories) for the default branch, keeping any "#fragment" suffix;
- if it does not exist anywhere, it is left unchanged so validation still
  reports it.

Links inside fenced code blocks are skipped, and link text is never
modified. Only the Python standard library is used.
"""

import re
from pathlib import Path

DEFAULT_REPO_URL = "https://github.com/tomtom87/fabricate"
DEFAULT_BRANCH = "main"

# Inline link or image: [text](target) or ![alt](target). Group 1 is the
# bracketed text (kept verbatim, including the leading "!" of images),
# group 2 is the target, group 3 is an optional title before the ")".
_LINK_RE = re.compile(r"(!?\[[^\]]*\])\(\s*([^()\s]+)([^()]*)\)")

# A URI scheme such as "https:" or "mailto:" — anything that is not a
# relative path.
_SCHEME_RE = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:")

# Fenced code block delimiter: up to 3 leading spaces, then ``` or ~~~.
_FENCE_RE = re.compile(r"^ {0,3}(`{3,}|~{3,})")


def _github_target(target, page_dir, docs_dir, repo_root, repo_url):
    """Return the GitHub URL for a target outside docs/, or None to keep it."""
    if _SCHEME_RE.match(target) or target.startswith(("/", "#")):
        return None
    path_part, _, fragment = target.partition("#")
    if not path_part:
        return None
    resolved = (page_dir / path_part).resolve()
    if resolved == docs_dir or docs_dir in resolved.parents:
        return None  # still a link inside the docs site
    try:
        rel = resolved.relative_to(repo_root)
    except ValueError:
        return None  # outside the repository; leave it for validation
    if not resolved.exists():
        return None  # does not exist anywhere; leave it for validation
    kind = "tree" if resolved.is_dir() else "blob"
    url = f"{repo_url}/{kind}/{DEFAULT_BRANCH}/{rel.as_posix()}"
    if fragment:
        url += f"#{fragment}"
    return url


def _rewrite_line(line, page_dir, docs_dir, repo_root, repo_url):
    def _replace(match):
        new_target = _github_target(
            match.group(2), page_dir, docs_dir, repo_root, repo_url
        )
        if new_target is None:
            return match.group(0)
        return f"{match.group(1)}({new_target}{match.group(3)})"

    return _LINK_RE.sub(_replace, line)


def on_page_markdown(markdown, page, config, files):
    if page is None or getattr(page, "file", None) is None:
        return markdown
    docs_dir = Path(config["docs_dir"]).resolve()
    repo_root = docs_dir.parent
    repo_url = (config.get("repo_url") or DEFAULT_REPO_URL).rstrip("/")
    page_dir = Path(page.file.abs_src_path).parent

    out = []
    fence = None  # (fence character, fence length) of the open fence, if any
    for line in markdown.split("\n"):
        match = _FENCE_RE.match(line)
        if fence is None:
            if match:
                fence = (match.group(1)[0], len(match.group(1)))
            else:
                line = _rewrite_line(line, page_dir, docs_dir, repo_root, repo_url)
        elif (
            match
            and match.group(1)[0] == fence[0]
            and len(match.group(1)) >= fence[1]
            and line.strip() == match.group(1)
        ):
            fence = None
        out.append(line)
    return "\n".join(out)
