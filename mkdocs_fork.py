"""What each page says of being a fork's: a banner that leads to WezTerm and to the page of the same
name in its documentation, and which of the two pages is the one search engines are sent to.

A page the fork did not change is WezTerm's, so its canonical address is WezTerm's page. The fork's
main begins with a commit that holds WezTerm's tree, and each release of WezTerm it takes in is one
commit; the message of each names WezTerm's commit. What changed from one of these to the next is the
fork's work, but for the names the fork goes by.
"""
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent
WEZTERM = "https://wezterm.org/"
# The fork's names, and WezTerm's for the same thing.
NAMES = (
    ("wsb-wezterm", "wezterm"),
    ("wsb_wezterm", "wezterm"),
    ("WSB_WEZTERM", "WEZTERM"),
    ("WsbWezterm", "WezTerm"),
)

# The message of a commit that holds, or takes in, a commit of WezTerm's.
INTAKE = r"wezterm/wezterm@[0-9a-f]\{40\}"

# The sources of the documentation, by their paths in docs/: WezTerm's, those of them the fork
# changed, and the folders where it added or removed a page.
wezterms, changed, relisted = set(), set(), set()


def git(*arguments, given=None):
    return subprocess.run(
        ["git", "-C", str(ROOT), *arguments], input=given, stdout=subprocess.PIPE, check=True
    ).stdout


def is_source(path):
    return path.endswith((".md", ".markdown")) or path == "colorschemes/data.json"


def sources_at(commit):
    """The sources a commit holds, in WezTerm's names."""
    entries = []
    for entry in git("ls-tree", "-r", "-z", commit, "docs").split(b"\0"):
        if entry:
            kind, path = entry.split(b"\t", 1)
            path = path.decode().removeprefix("docs/")
            if is_source(path):
                entries.append((path, kind.split()[2]))
    held = git("cat-file", "--batch", given=b"".join(blob + b"\n" for _, blob in entries))
    sources, at = {}, 0
    for path, _ in entries:
        end = held.index(b"\n", at)
        size = int(held[at:end].split()[2])
        sources[path] = in_wezterms_names(held[end + 1 : end + 1 + size])
        at = end + 1 + size + 1
    return sources


def sources_here():
    """The sources in the working tree, in WezTerm's names."""
    tracked = git("ls-files", "-z", "--cached", "--others", "--exclude-standard", "docs")
    paths = {path.decode().removeprefix("docs/") for path in tracked.split(b"\0") if path}
    return {
        path: in_wezterms_names((ROOT / "docs" / path).read_bytes())
        for path in paths
        if is_source(path) and (ROOT / "docs" / path).is_file()
    }


def in_wezterms_names(source):
    text = source.decode()
    for ours, theirs in NAMES:
        text = text.replace(ours, theirs)
    return re.sub(r"\s+", " ", text).lower()


def on_startup(command, dirty):
    """Finds what the fork changed since each commit of WezTerm's it took in, until the next one."""
    if git("rev-parse", "--is-shallow-repository").strip() == b"true":
        raise SystemExit(
            "mkdocs_fork: this clone is shallow, and which pages are WezTerm's is read from the "
            "whole history: run `git fetch --unshallow`"
        )
    intakes = git("log", "--reverse", "--format=%H", f"--grep={INTAKE}", "HEAD").decode().split()
    first = git("rev-list", "--max-parents=0", "HEAD").decode().split()
    if intakes[:1] != first:
        raise SystemExit(
            "mkdocs_fork: this history does not begin with a commit that holds WezTerm's tree and "
            "names it as wezterm/wezterm@<commit>: build the docs of the fork's main"
        )
    added = set()
    for start, following in zip(intakes, intakes[1:] + [None]):
        before = sources_at(start)
        after = sources_at(f"{following}^") if following else sources_here()
        wezterms.update(before)
        added.update(after.keys() - before.keys())
        changed.update(path for path in before.keys() & after.keys() if before[path] != after[path])
        relisted.update(path.rpartition("/")[0] for path in before.keys() ^ after.keys())
    wezterms.difference_update(added)


def source_of(path):
    """What a page is made of: itself, or for one ci/generate-docs.py writes, what it is made from."""
    if path.startswith("colorschemes/") and path.count("/") == 2:
        return "colorschemes/data.json"
    beginning = path.removesuffix(".md") + ".markdown"
    return beginning if (ROOT / "docs" / beginning).is_file() else path


def on_page_markdown(markdown, page, config, files):
    # What changes.md takes from the README links files as the repository has them: the source of a
    # listing, which is here the page made from it, and files outside docs/, which are at GitHub.
    if page.file.src_uri == "changes.md":
        markdown = markdown.replace("/index.markdown", "/index.md")
        # A list within a list is indented by two spaces there, and by four for MkDocs.
        markdown = re.sub(r"(?m)^  (?=\S)", "    ", markdown)
        return re.sub(r"\]\(\.\./", f"]({config.repo_url}/blob/main/", markdown)
    return markdown


def on_nav(nav, config, files):
    """Finds what each page is, and the address it names as its own."""
    for page in nav.pages + [file.page for file in files.documentation_pages() if file.page not in nav.pages]:
        path = page.file.src_uri
        source = source_of(path)
        # A listing of the pages of its folder is made of them too.
        listing = source.endswith("/index.markdown")
        page.in_wezterm = WEZTERM + page.file.url if source in wezterms else None
        page.changed = (
            source not in wezterms
            or source in changed
            or (listing and source.rpartition("/")[0] in relisted)
        )
        page.canonical_url = (
            # The address the host answers at, without the page's .html.
            re.sub(r"(?:(?<=/)index)?\.html$", "", page.canonical_url)
            if page.changed
            else page.in_wezterm
        )


def on_template_context(context, template_name, config):
    # The site map lists the pages search engines are to find here.
    if template_name in ("sitemap.xml", "sitemap.xml.gz"):
        context["pages"] = [file for file in context["pages"] if file.page.changed]
    return context
