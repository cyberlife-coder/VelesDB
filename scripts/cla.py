"""Verify CLA evidence from GitHub without running code from a pull request."""

import base64
import json
import os
from pathlib import Path
import subprocess
import sys
from urllib.parse import urlencode

SIGNATURE = "I have read the CLA Document and I hereby sign the CLA"
LEDGER = "signatures/cla.json"
ACTIONS_BOT_ID = 41898282
DELETED_USER_ID = 10137  # GitHub's shared ghost identity.
# GitHub account IDs of cyberlife-coder, dependabot[bot] and github-actions[bot].
ALLOWLIST = {174732281, 49699333, ACTIONS_BOT_ID}
MARKER = "<!-- velesdb-cla -->"
PAGE = "pageInfo { hasNextPage endCursor }"
AUTHORS = "nodes { user { login databaseId } } " + PAGE
COMMITS = """
query($owner:String!,$name:String!,$number:Int!,$after:String) {
  repository(owner:$owner,name:$name) { pullRequest(number:$number) {
    headRefOid baseRefName baseRefOid commits(first:100,after:$after) {
      nodes { commit { id authors(first:10) { AUTHORS } } } PAGE
    }
  } }
}""".replace("AUTHORS", AUTHORS).replace("PAGE", PAGE)
MORE_AUTHORS = """
query($id:ID!,$after:String!) {
  node(id:$id) { ... on Commit { authors(first:100,after:$after) { AUTHORS } } }
}""".replace("AUTHORS", AUTHORS)


class StaleHead(Exception):
    """The event describes a head that is no longer under review."""


def gh(*args, payload=None):
    command = ["gh", "api", *args]
    if payload is not None:
        command += ["--input", "-"]
    result = subprocess.run(
        command, input=json.dumps(payload) if payload is not None else None,
        capture_output=True, text=True, check=True,
    )
    return json.loads(result.stdout)


def pages(path):
    return [item for page in gh("--paginate", "--slurp", path) for item in page]


def gql(query, variables):
    response = gh("graphql", payload={"query": query, "variables": variables})
    if response.get("errors"):
        raise ValueError("GitHub could not resolve the commit authors")
    return response["data"]


def connection(first, next_page):
    page = first
    while True:
        yield from page["nodes"]
        info = page["pageInfo"]
        if not info["hasNextPage"]:
            return
        if not info["endCursor"]:
            raise ValueError("Incomplete GitHub pagination")
        page = next_page(info["endCursor"])


def revision(pr):
    return pr["head"]["sha"], pr["base"]["ref"], pr["base"]["sha"]


def commit_authors(repo, number, expected):
    owner, name = repo.split("/")
    variables = {"owner": owner, "name": name, "number": number}

    def commits(after):
        pr = gql(COMMITS, {**variables, "after": after})["repository"]["pullRequest"]
        if (pr["headRefOid"], pr["baseRefName"], pr["baseRefOid"]) != expected:
            raise StaleHead
        return pr["commits"]

    authors = {}
    for node in connection(commits(None), commits):
        commit = node["commit"]

        def remaining(after):
            return gql(MORE_AUTHORS, {"id": commit["id"], "after": after})["node"]["authors"]

        users = [actor["user"] for actor in connection(commit["authors"], remaining)]
        for user in users or [None]:
            if user is None or user.get("databaseId") in (None, DELETED_USER_ID):
                authors[None] = "unlinked Git author"
            else:
                authors[user["databaseId"]] = user["login"]
    if not authors:
        raise ValueError("GitHub returned no commit authors")
    return authors


def positive_id(value):
    if type(value) is not int or value < 1:
        raise ValueError("Invalid GitHub identifier")
    return value


def ledger(repo, ref):
    data = gh(f"repos/{repo}/contents/{LEDGER}?" + urlencode({"ref": ref}))
    if data["type"] != "file" or data["encoding"] != "base64":
        raise ValueError("The signature register must be a regular JSON file")
    entries = json.loads(base64.b64decode(data["content"]))["signedContributors"]
    indexed = {positive_id(entry["id"]): entry for entry in entries}
    if len(indexed) != len(entries):
        raise ValueError("Duplicate signer in the signature register")
    return indexed


def receipt(comment, repo_id, number):
    if comment["body"].strip().casefold() != SIGNATURE.casefold():
        return None
    user = comment.get("user") or {}
    if user.get("id") in (None, DELETED_USER_ID):
        return None
    return {
        "name": user["login"], "id": positive_id(user["id"]),
        "comment_id": positive_id(comment["id"]), "created_at": comment["created_at"],
        "repoId": repo_id, "pullRequestNo": number,
    }


def proposed_receipts(repo, pr, canonical):
    base, head = pr["base"], pr["head"]
    proposed = ledger(head["repo"]["full_name"], head["sha"])
    if proposed == canonical:
        return
    merge_base = gh(f"repos/{repo}/compare/{base['sha']}...{head['sha']}?per_page=1")
    original = ledger(repo, merge_base["merge_base_commit"]["sha"])
    if not all(proposed.get(key) == entry for key, entry in original.items()):
        raise ValueError("A recorded CLA signature was removed or altered")
    for key in proposed.keys() - original.keys():
        entry = proposed[key]
        if key in canonical and entry != canonical[key]:
            raise ValueError("A canonical signature cannot be replaced")
        verify_receipt(repo, base["repo"]["id"], entry)
        yield key


def verify_receipt(repo, repo_id, entry):
    number = positive_id(entry["pullRequestNo"])
    comment = gh(f"repos/{repo}/issues/comments/{positive_id(entry['comment_id'])}")
    signed_pr = gh(f"repos/{repo}/pulls/{number}")
    if comment["issue_url"] != signed_pr["issue_url"]:
        raise ValueError("The CLA comment belongs to another pull request")
    expected = receipt(comment, repo_id, number)
    if expected != entry or type(entry["repoId"]) is not int:
        raise ValueError("The proposed CLA receipt does not match the GitHub comment")


def new_pull_numbers(items, seen):
    for item in items:
        number = positive_id(item["number"])
        if number not in seen and "pull_request" in item:
            yield number
        seen.add(number)


def historical_candidates(repo, login):
    query = f'repo:{repo} is:pr in:comments commenter:{login} "{SIGNATURE}"'
    seen = set()
    incomplete = False
    # GitHub Search serves at most 1,000 matches per query. An indexed match
    # is only a candidate: the original PR comment supplies the evidence.
    for page in range(1, 11):
        params = {"q": query, "per_page": 100, "page": page, "sort": "created", "order": "asc"}
        result = gh("search/issues?" + urlencode(params))
        incomplete |= result["incomplete_results"]
        yield from new_pull_numbers(result["items"], seen)
        if len(result["items"]) < 100 or len(seen) >= result["total_count"]:
            break
    if incomplete or len(seen) < result["total_count"]:
        raise ValueError("GitHub signature search was incomplete; recheck or submit the original receipt")


def signed_on_pull(repo, repo_id, uid, number):
    endpoint = f"repos/{repo}/issues/{number}/comments?per_page=100"
    for comment in pages(endpoint):
        if (comment.get("user") or {}).get("id") == uid and receipt(comment, repo_id, number):
            original = gh(f"repos/{repo}/pulls/{number}")
            if original["base"]["repo"]["id"] == repo_id and comment["issue_url"] == original["issue_url"]:
                return True
    return False


def previously_signed(repo, repo_id, uid, login, current_number):
    return any(signed_on_pull(repo, repo_id, uid, number)
               for number in historical_candidates(repo, login) if number != current_number)


def assess(repo, pr, comments):
    number = pr["number"]
    authors = commit_authors(repo, number, revision(pr))
    base_repo = pr["base"]["repo"]
    canonical = ledger(repo, base_repo["default_branch"])
    signed = set(canonical).union(proposed_receipts(repo, pr, canonical))
    for comment in comments:
        entry = receipt(comment, base_repo["id"], number)
        if entry:
            signed.add(entry["id"])
    known = signed | ALLOWLIST
    return [name for uid, name in authors.items() if uid not in known
            and (uid is None or not previously_signed(repo, base_repo["id"], uid, name, number))]


def candidates(repo, event):
    if "workflow_run" not in event:
        return [event["issue"]["number"]]
    run = event["workflow_run"]
    head_repo = run["head_repository"]
    query = urlencode({"head": head_repo["owner"]["login"] + ":" + run["head_branch"],
                       "state": "open", "per_page": 100})
    return [pr["number"] for pr in pages(f"repos/{repo}/pulls?{query}")
            if pr["head"]["sha"] == run["head_sha"] and pr["head"]["repo"]["id"] == head_repo["id"]]


def bot_comment(comments):
    for comment in comments:
        if (comment.get("user") or {}).get("id") == ACTIONS_BOT_ID and (
            comment["body"].startswith(MARKER + "\n") or
            comment["body"].endswith("CLA Assistant Lite bot**.</sub>") or
            comment["body"].endswith("CLA Assistant Lite bot****.</sub>")
        ):
            return comment
    return None


def update_comment(repo, number, comments, missing):
    old = bot_comment(comments)
    if not missing and old is None:
        return
    if missing:
        people = ", ".join(f"`{name}`" for name in sorted(missing))
        body = (f"CLA signature required for {people}.\n\n"
                f"Read the [contributor license agreement](https://github.com/{repo}/blob/develop/"
                f"CONTRIBUTING.md#contributor-license-agreement-cla), then post this comment:\n\n"
                f"> {SIGNATURE}\n\nAn unlinked author must link their commit to a GitHub account.")
    else:
        body = "All contributors have signed the CLA. Thank you!"
    body = MARKER + "\n" + body
    if old is None:
        gh(f"repos/{repo}/issues/{number}/comments", payload={"body": body})
    elif old["body"] != body:
        gh("--method", "PATCH", f"repos/{repo}/issues/comments/{old['id']}", payload={"body": body})


def status(repo, sha, state, description, number):
    url = f"{os.environ['GITHUB_SERVER_URL']}/{repo}/actions/runs/{os.environ['GITHUB_RUN_ID']}"
    gh(f"repos/{repo}/statuses/{sha}", payload={
        "state": state, "context": f"cla-assistant / PR {number}", "description": description, "target_url": url,
    })


def current(repo, number, expected):
    pr = gh(f"repos/{repo}/pulls/{number}")
    if pr["state"] != "open" or revision(pr) != expected:
        raise StaleHead
    return pr


def verify_revision(repo, pr):
    number = pr["number"]
    expected = revision(pr)
    sha = expected[0]
    status(repo, sha, "pending", "Checking contributor signatures", number)
    try:
        comments = pages(f"repos/{repo}/issues/{number}/comments?per_page=100")
        missing = assess(repo, pr, comments)
        current(repo, number, expected)
        update_comment(repo, number, comments, missing)
        current(repo, number, expected)
        state = "failure" if missing else "success"
        status(repo, sha, state, "Signature required" if missing else "All contributors covered", number)
        return int(bool(missing))
    except StaleHead:
        raise
    except Exception:
        current(repo, number, expected)
        status(repo, sha, "error", "Could not verify CLA evidence", number)
        raise


def verify(repo, number, event):
    endpoint = f"repos/{repo}/pulls/{number}"
    pr = gh(endpoint)
    sha = event.get("workflow_run", {}).get("head_sha", pr["head"]["sha"])
    for _ in range(2):
        if pr["state"] != "open" or pr["head"]["sha"] != sha:
            return 0
        try:
            return verify_revision(repo, pr)
        except StaleHead:
            pr = gh(endpoint)
    if pr["state"] != "open" or pr["head"]["sha"] != sha:
        return 0
    status(repo, sha, "error", "Base changed during verification; request a recheck", number)
    return 1


def print_receipt(path):
    event = json.loads(Path(path).read_text())
    issue, comment = event["issue"], event["comment"]
    if event.get("action") == "deleted" or "pull_request" not in issue or comment["issue_url"] != issue["url"]:
        return 1
    entry = receipt(comment, positive_id(event["repository"]["id"]), positive_id(issue["number"]))
    if entry is None:
        return 1
    print(json.dumps(entry, indent=2))
    return 0


def main():
    if sys.argv[1] == "receipt":
        return print_receipt(sys.argv[2])
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
    repo = os.environ["GITHUB_REPOSITORY"]
    if sys.argv[1] == "resolve":
        return print("numbers=" + json.dumps(candidates(repo, event)))
    return verify(repo, int(sys.argv[2]), event)


if __name__ == "__main__":
    sys.exit(main())
