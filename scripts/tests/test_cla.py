"""Contract tests for the CLA worker. All GitHub reads and writes are simulated."""

from pathlib import Path
import re
import unittest
from unittest.mock import patch

from scripts import cla


REPO = "example/upstream"
NUMBER = 7
SIGNER = 123
SHA = "abc"
PR = {
    "number": NUMBER, "state": "open", "issue_url": "https://api.github.com/repos/example/upstream/issues/7",
    "base": {"sha": "base", "ref": "develop", "repo": {"id": 42, "default_branch": "develop"}},
    "head": {"sha": SHA, "repo": {"id": 8, "full_name": "example/fork"}},
}


def comment(uid=SIGNER, body=cla.SIGNATURE):
    return {"body": body, "id": 111, "created_at": "2026-04-27T15:41:51Z",
            "issue_url": PR["issue_url"], "user": {"id": uid, "login": "contributor"}}


def page(nodes, cursor=None):
    return {"nodes": nodes, "pageInfo": {"hasNextPage": bool(cursor), "endCursor": cursor}}


def actor(uid):
    return {"user": {"databaseId": uid, "login": f"account-{uid}"}}


class Identity(unittest.TestCase):
    def test_paginate_commits_and_coauthors_and_keep_unlinked_author(self):
        def query(document, variables):
            if document == cla.MORE_AUTHORS:
                self.assertEqual(variables, {"id": "commit1", "after": "next-author"})
                return {"node": {"authors": page([{"user": None}, actor(cla.DELETED_USER_ID), actor(123)])}}
            if variables["after"] is None:
                commits = page([{"commit": {"id": "commit1", "authors": page([actor(1)], "next-author")}}], "next-commit")
            else:
                self.assertEqual(variables["after"], "next-commit")
                commits = page([{"commit": {"id": "commit2", "authors": page([actor(2)])}}])
            return {"repository": {"pullRequest": {"headRefOid": SHA, "baseRefName": "develop", "baseRefOid": "base", "commits": commits}}}

        with patch.object(cla, "gql", side_effect=query):
            self.assertEqual(set(cla.commit_authors(REPO, NUMBER, cla.revision(PR))), {1, 2, SIGNER, None})

    def test_maintainer_id_and_archive_accepted_unknown_and_name_impostor_refused(self):
        authors = {174732281: "renamed-maintainer", SIGNER: "contributor",
                   444: "cyberlife-coder", None: "unlinked Git author"}
        with patch.object(cla, "commit_authors", return_value=authors), \
             patch.object(cla, "ledger", return_value={SIGNER: {}}), \
             patch.object(cla, "previously_signed", return_value=False):
            self.assertEqual(cla.assess(REPO, PR, []), ["cyberlife-coder", "unlinked Git author"])

    def test_attestation_must_be_posted_by_the_author_and_match_the_phrase(self):
        with patch.object(cla, "commit_authors", return_value={SIGNER: "contributor"}), \
             patch.object(cla, "ledger", return_value={}), \
             patch.object(cla, "previously_signed", return_value=False):
            self.assertEqual(cla.assess(REPO, PR, [comment(55), comment(body="quoted: " + cla.SIGNATURE)]), ["contributor"])
            self.assertEqual(cla.assess(REPO, PR, [comment(body="  " + cla.SIGNATURE.upper() + "\n")]), [])


class HistoricalSignature(unittest.TestCase):
    def test_only_uncovered_linked_authors_need_a_historical_lookup(self):
        authors = {174732281: "owner", 1: "archived", 2: "signed-here", 3: "signed-earlier", None: "unlinked"}
        with patch.object(cla, "ledger", return_value={1: {}}), \
             patch.object(cla, "commit_authors", return_value=authors), \
             patch.object(cla, "previously_signed", return_value=True) as find:
            self.assertEqual(cla.assess(REPO, PR, [comment(2)]), ["unlinked"])
            find.assert_called_once_with(REPO, 42, 3, "signed-earlier", NUMBER)

    def test_historical_attestation_uses_immutable_user_id_and_original_pr(self):
        original = {**PR, "issue_url": "https://api.github.com/repos/example/upstream/issues/9"}
        proof = {**comment(), "issue_url": original["issue_url"]}
        with patch.object(cla, "historical_candidates", return_value=[NUMBER, 9]), \
             patch.object(cla, "pages", return_value=[{**comment(), "user": None}, comment(777), comment(body="quoted"), proof]), \
             patch.object(cla, "gh", return_value=original):
            self.assertTrue(cla.previously_signed(REPO, 42, SIGNER, "renamed", NUMBER))
            self.assertFalse(cla.previously_signed(REPO, 999, SIGNER, "renamed", NUMBER))
            self.assertFalse(cla.previously_signed(REPO, 42, 999, "contributor", NUMBER))

    def test_search_candidates_without_a_verified_attestation_prove_nothing(self):
        with patch.object(cla, "historical_candidates", return_value=[9]), \
             patch.object(cla, "pages", return_value=[comment(777), comment(body=">" + cla.SIGNATURE)]), \
             patch.object(cla, "gh") as read:
            self.assertFalse(cla.previously_signed(REPO, 42, SIGNER, "contributor", NUMBER))
            read.assert_not_called()

    def test_search_pagination_and_incomplete_search_fail_closed(self):
        first = [{"number": number, "pull_request": {}} for number in range(1, 101)]
        results = [{"items": first, "total_count": 101, "incomplete_results": False},
                   {"items": [{"number": 101, "pull_request": {}}], "total_count": 101, "incomplete_results": False}]
        with patch.object(cla, "gh", side_effect=results) as read:
            self.assertEqual(list(cla.historical_candidates(REPO, "contributor")), list(range(1, 102)))
            self.assertIn("page=2", read.call_args.args[0])
        for total, incomplete in [(1001, False), (0, True)]:
            limited = {"items": [], "total_count": total, "incomplete_results": incomplete}
            with patch.object(cla, "gh", return_value=limited), self.assertRaisesRegex(ValueError, "incomplete"):
                list(cla.historical_candidates(REPO, "contributor"))


class Archive(unittest.TestCase):
    def verify_change(self, original, proposed, canonical=None, proof=None):
        def get(path):
            if "/compare/" in path:
                return {"merge_base_commit": {"sha": "ancestor"}}
            if "/issues/comments/" in path:
                return proof or comment()
            if "/pulls/" in path:
                return PR
            self.fail(path)
        with patch.object(cla, "ledger", side_effect=[proposed, original]), patch.object(cla, "gh", side_effect=get):
            return list(cla.proposed_receipts(REPO, PR, canonical or {}))

    def test_authentic_new_receipt_and_different_canonical_newer_than_branch(self):
        entry = cla.receipt(comment(), 42, NUMBER)
        self.assertEqual(self.verify_change({}, {SIGNER: entry}, {88: {"id": 88}}), [SIGNER])
        self.assertEqual(self.verify_change({}, {}, {88: {"id": 88}}), [])

    def test_forged_receipt_and_wrong_pull_request_are_rejected(self):
        entry = cla.receipt(comment(), 42, NUMBER)
        for key, value in (("id", 42), ("name", "maintainer"), ("repoId", 55), ("created_at", "yesterday")):
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.verify_change({}, {SIGNER: {**entry, key: value}})
        with self.assertRaisesRegex(ValueError, "another pull"):
            self.verify_change({}, {SIGNER: entry}, proof={**comment(), "issue_url": "different"})

    def test_removal_or_replacement_rejected_even_when_branch_diverged(self):
        original = {SIGNER: cla.receipt(comment(), 42, NUMBER)}
        for proposed in ({}, {SIGNER: {**original[SIGNER], "name": "other"}}):
            with self.subTest(proposed=proposed), self.assertRaisesRegex(ValueError, "removed or altered"):
                self.verify_change(original, proposed, {**original, 88: {"id": 88}})
        with self.assertRaisesRegex(ValueError, "cannot be replaced"):
            self.verify_change({}, original, {SIGNER: {**original[SIGNER], "comment_id": 222}})


class Events(unittest.TestCase):
    def test_fork_with_empty_workflow_run_pull_requests_matches_live_fork_and_sha(self):
        event = {"workflow_run": {"head_repository": {"owner": {"login": "forker"}, "id": 8},
                                  "head_branch": "fix/with-dash", "head_sha": SHA, "pull_requests": []}}
        stale = {**PR, "number": 8, "head": {**PR["head"], "sha": "new"}}
        foreign = {**PR, "number": 9, "head": {**PR["head"], "repo": {"id": 666}}}
        with patch.object(cla, "pages", return_value=[stale, foreign, PR]) as read:
            self.assertEqual(cla.candidates(REPO, event), [NUMBER])
            self.assertIn("head=forker%3Afix%2Fwith-dash", read.call_args.args[0])

    def test_two_pull_requests_on_the_same_sha_have_independent_statuses(self):
        env = {"GITHUB_SERVER_URL": "https://github.com", "GITHUB_RUN_ID": "10"}
        with patch.dict(cla.os.environ, env), patch.object(cla, "gh") as send:
            cla.status(REPO, SHA, "success", "signed", 7)
            cla.status(REPO, SHA, "failure", "unsigned", 8)
            self.assertEqual(send.call_args_list[0].args, send.call_args_list[1].args)
            contexts = [call.kwargs["payload"]["context"] for call in send.call_args_list]
            self.assertEqual(contexts, ["cla-assistant / PR 7", "cla-assistant / PR 8"])

    def test_stale_head_cannot_publish_success(self):
        moved = {**PR, "head": {"sha": "new"}}
        with patch.object(cla, "gh", side_effect=[PR, moved, moved]), \
             patch.object(cla, "pages", return_value=[]), patch.object(cla, "assess", return_value=[]), \
             patch.object(cla, "update_comment") as post, patch.object(cla, "status") as status:
            self.assertEqual(cla.verify(REPO, NUMBER, {"workflow_run": {"head_sha": SHA}}), 0)
            post.assert_not_called()
            self.assertEqual([call.args[2] for call in status.call_args_list], ["pending"])

    def test_retarget_or_base_move_rechecks_new_revision_before_success(self):
        for changed in ({"ref": "main"}, {"sha": "new-base"}):
            moved = {**PR, "base": {**PR["base"], **changed}}
            reads = [PR, PR, moved, moved, moved, moved]
            with self.subTest(changed=changed), patch.object(cla, "gh", side_effect=reads), \
                 patch.object(cla, "pages", return_value=[]), patch.object(cla, "assess", return_value=[]) as assess, \
                 patch.object(cla, "update_comment"), patch.object(cla, "status") as status:
                self.assertEqual(cla.verify(REPO, NUMBER, {}), 0)
                self.assertEqual([call.args[1] for call in assess.call_args_list], [PR, moved])
                self.assertEqual([call.args[2] for call in status.call_args_list], ["pending", "pending", "success"])

    def test_repeated_base_changes_end_in_an_explicit_error_on_the_current_head(self):
        moved = {**PR, "base": {**PR["base"], "sha": "new-base"}}
        reads = [PR, moved, moved, PR, PR]
        with patch.object(cla, "gh", side_effect=reads), patch.object(cla, "pages", return_value=[]), \
             patch.object(cla, "assess", return_value=[]), patch.object(cla, "status") as status:
            self.assertEqual(cla.verify(REPO, NUMBER, {}), 1)
            self.assertEqual([call.args[2] for call in status.call_args_list], ["pending", "pending", "error"])

    def test_retarget_while_paging_commit_authors_invalidates_the_snapshot(self):
        first = {"headRefOid": SHA, "baseRefName": "develop", "baseRefOid": "base",
                 "commits": page([{"commit": {"id": "immutable", "authors": page([actor(1)])}}], "next")}
        changed = {**first, "baseRefName": "main", "commits": page([])}
        replies = [{"repository": {"pullRequest": node}} for node in (first, changed)]
        with patch.object(cla, "gql", side_effect=replies), self.assertRaises(cla.StaleHead):
            cla.commit_authors(REPO, NUMBER, cla.revision(PR))

    def test_unavailable_evidence_publishes_an_error_without_accepting_the_pr(self):
        with patch.object(cla, "gh", return_value=PR), patch.object(cla, "pages", return_value=[]), \
             patch.object(cla, "assess", side_effect=ValueError("API incomplete")), \
             patch.object(cla, "update_comment") as post, patch.object(cla, "status") as status:
            with self.assertRaisesRegex(ValueError, "API incomplete"):
                cla.verify(REPO, NUMBER, {})
            post.assert_not_called()
            self.assertEqual([call.args[2] for call in status.call_args_list], ["pending", "error"])

    def test_forged_sticky_comment_is_not_edited_and_success_is_idempotent(self):
        forged = comment(body=cla.MARKER + "\nFake")
        with patch.object(cla, "gh") as send:
            cla.update_comment(REPO, NUMBER, [forged], ["unsigned"])
            path = send.call_args.args[0]
            self.assertEqual(path, f"repos/{REPO}/issues/{NUMBER}/comments")
            sticky = comment(uid=cla.ACTIONS_BOT_ID, body=send.call_args.kwargs["payload"]["body"])
            send.reset_mock()
            cla.update_comment(REPO, NUMBER, [sticky], ["unsigned"])
            send.assert_not_called()
            cla.update_comment(REPO, NUMBER, [sticky], [])
            self.assertEqual(send.call_args.args[:2], ("--method", "PATCH"))


class Workflow(unittest.TestCase):
    def test_only_trusted_workflow_code_is_checked_out_and_contents_are_read_only(self):
        root = Path(__file__).resolve().parents[2]
        text = (root / ".github/workflows/cla.yml").read_text()
        self.assertNotIn("pull_request_target:", text)
        self.assertEqual(re.findall(r"^\s*contents: (\w+)$", text, re.MULTILINE), ["read", "read"])
        uses = [line.strip() for line in text.splitlines() if "- uses:" in line]
        self.assertEqual(len(uses), 2)
        for action in uses:
            self.assertRegex(action, r"^- uses: actions/checkout@[a-f0-9]{40}")
        for step in text.split("- uses: actions/checkout@")[1:]:
            config = step.split("\n      - ", 1)[0]
            self.assertIn("ref: ${{ github.workflow_sha }}", config)
            self.assertIn("persist-credentials: false", config)

    def test_receipt_precedes_multi_author_verdict_and_skips_deleted_comments(self):
        root = Path(__file__).resolve().parents[2]
        text = (root / ".github/workflows/cla.yml").read_text()
        self.assertLess(text.index("scripts/cla.py receipt"), text.index("scripts/cla.py verify"))
        self.assertIn("github.event.action != 'deleted'", text)


if __name__ == "__main__":
    unittest.main()
