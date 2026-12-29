"""What each page says of being a fork's: a banner that leads to WezTerm and to the page of the same
name in its documentation, and which of the two pages is the one search engines are sent to.

A page the fork did not change is WezTerm's, so its canonical address is WezTerm's page. The fork's
main begins with a commit that holds WezTerm's tree where the fork branched from it: a page is
unchanged when its source is the one there, but for the names the fork goes by.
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

wezterms_sources: dict[str, bytes] = {}


def git(*arguments, given=None):
    return subprocess.run(
        ["git", "-C", str(ROOT), *arguments], input=given, stdout=subprocess.PIPE, check=True
    ).stdout


def base():
    """The commit that holds WezTerm's tree where the fork branched from it."""
    if git("rev-parse", "--is-shallow-repository").strip() == b"true":
        raise SystemExit(
            "mkdocs_fork: this clone is shallow, and WezTerm's pages are read from the first "
            "commit of its history: run `git fetch --unshallow`"
        )
    commits = git("rev-list", "--max-parents=0", "HEAD").decode().split()
    if len(commits) != 1 or not git("log", "-1", "--format=%s", commits[0]).startswith(
        b"WezTerm at wezterm/wezterm@"
    ):
        raise SystemExit(
            "mkdocs_fork: this history does not begin with one commit that holds WezTerm's tree: "
            "build the docs of the fork's main"
        )
    return commits[0]


def on_startup(command, dirty):
    """Reads the sources of WezTerm's documentation at the fork's base."""
    entries = []
    for entry in git("ls-tree", "-r", "-z", base(), "docs").split(b"\0"):
        if entry:
            kind, path = entry.split(b"\t", 1)
            entries.append((path.decode().removeprefix("docs/"), kind.split()[2]))
    held = git("cat-file", "--batch", given=b"\n".join(blob for _, blob in entries) + b"\n")
    at = 0
    for path, _ in entries:
        end = held.index(b"\n", at)
        size = int(held[at:end].split()[2])
        if path.endswith((".md", ".markdown", ".json")):
            wezterms_sources[path] = held[end + 1 : end + 1 + size]
        at = end + 1 + size + 1


def in_wezterms_names(source):
    text = source.decode()
    for ours, wezterms in NAMES:
        text = text.replace(ours, wezterms)
    return re.sub(r"\s+", " ", text).lower()


def source_of(path):
    """What a page is made of: itself, or for one ci/generate-docs.py writes, what it is made from."""
    if path.startswith("colorschemes/") and path.count("/") == 2:
        return "colorschemes/data.json"
    beginning = path.removesuffix(".md") + ".markdown"
    return beginning if (ROOT / "docs" / beginning).is_file() else path


def lists_other_pages(path, source):
    """Whether a page lists the pages of its folder, and the fork added or removed one there."""
    if not source.endswith("/index.markdown"):
        return False
    folder = path.removesuffix("index.md")
    here = {f"{folder}{page.name}" for page in (ROOT / "docs" / folder).glob("*.md")}
    there = {name for name in wezterms_sources if re.fullmatch(re.escape(folder) + r"[^/]*\.md", name)}
    return here - {path} != there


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
        theirs = wezterms_sources.get(source)
        page.in_wezterm = WEZTERM + page.file.url if theirs is not None else None
        page.changed = (
            theirs is None
            or lists_other_pages(path, source)
            or in_wezterms_names(theirs)
            != in_wezterms_names((ROOT / "docs" / source).read_bytes())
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
