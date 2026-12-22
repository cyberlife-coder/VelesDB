"""Every build of this repository installs rust-toolchain.toml's toolchain, from that file, first.

rustup resolves ``rust-toolchain.toml`` on every ``cargo`` or ``rustc`` call made
inside the repository, whatever toolchain a step installed. A version written in
a workflow is therefore dead, and worse than dead: when it is not the file's, or
lacks the file's components, the first cargo call makes rustup install the
file's toolchain in the middle of a build step. That implicit install is where
``Python Integrations`` and ``Python SDK Tests`` died, intermittently, inside
``pip install ./crates/velesdb-python`` (runs 34509954412, 34597461423,
34656653039, 34760724019)::

    info: syncing channel updates for 1.90-x86_64-unknown-linux-gnu
    info: downloading 6 components
    info: rolling back changes
    error: failed to install component: 'clippy-preview-x86_64-unknown-linux-gnu',
    detected conflict: 'bin/cargo-clippy'

So the file is the only pin, and only an install step may install it. Two layers hold that.

At runtime, every workflow sets ``RUSTUP_AUTO_INSTALL: "0"`` in its top-level
``env`` (rustup 1.28.1 and later honour it). A cargo, rustc or rustup call that
reaches a toolchain no earlier step installed then fails at once with rustup's
``error: toolchain '<name>' is not installed`` instead of installing it
mid-build, whatever shell form reached it. That setting, not the static scan
below, is what catches every call: shell is not parsed here, and a scan of it
never converges. The setting does not reach inside a Docker build or container,
which is why Dockerfiles are checked on their own.

Statically, over every workflow (``*.yml``, ``*.yaml``), every composite action
and every Dockerfile, this suite holds that:

* every workflow sets ``RUSTUP_AUTO_INSTALL`` to ``"0"`` in its top-level
  ``env`` (a composite action, on each step), and the name appears nowhere else
  in the document: not in another ``env``, a ``run``, a ``shell`` or
  ``defaults``, since a mention can set, unset or re-enable it in forms no scan
  enumerates. Nothing runs ``rustup set auto-install`` either;
* nothing names a toolchain but ``nightly``: no ``RUST_VERSION``, no
  ``*toolchain`` key anywhere in a workflow, no ``RUSTUP_TOOLCHAIN``
  assignment (key, inline, ``export``, ``$GITHUB_ENV`` or Dockerfile ``ENV``),
  no ``rustup toolchain install|add``, ``install``, ``update``, ``default``,
  ``override set|add`` or ``run`` naming one, no ``cargo +<toolchain>`` (by
  path too), no ``FROM rust:<version>`` once ``ARG`` defaults are expanded,
  and the file's channel nowhere outside a comment;
* a call the scan reads finds its toolchain installed by an earlier step of the
  same job. It reads a ``Swatinem/rust-cache`` step (its ``cargo metadata``)
  and, in each ``run`` line outside a heredoc body, split at ``&&``, ``||``,
  ``;``, pipes and parentheses, a command whose text holds ``cargo``, ``rustc``
  or ``rustdoc``, ``cargo +X``, ``maturin build|develop``, ``wasm-pack``,
  ``napi build``, ``pip install`` or ``pip wheel`` of ``./crates/``. The toolchain it needs is
  ``X`` for ``cargo +X``; else the ``RUSTUP_TOOLCHAIN`` or rustup override in
  force; else the file of the checkout of this repository the call runs in,
  following ``working-directory``, ``cd``, ``pushd`` and ``popd`` to a literal
  directory, installed by ``rustup toolchain install`` with no toolchain name.
  Outside every checkout of this repository there is no such file: only the
  runner's default toolchain, or another repository's;
* the scan also reads a command whose first word is ``bash``, ``sh``, ``zsh``,
  ``python``, ``python3``, ``node`` or ``pwsh`` followed by a script path, or a
  path run as the command: that command reaches cargo when the script's text
  names cargo, rustc, rustdoc, rustup, maturin, wasm-pack or cross, or names,
  by a literal path that resolves, a script that does. A mention counts as a
  call: a script that only mentions one is listed in
  ``SCRIPTS_THAT_ONLY_NAME_A_TOOL`` with its reason. A script path it cannot
  resolve or read is a finding; a nested name holding ``$`` is not followed.
  Not read: heredoc bodies, wrapper words (``source``, ``.``, ``exec``,
  ``sudo``, ``timeout``, ``env <options>``, ``xargs``), ``python -m`` and what
  an installed module loads. The patterns of a ``case`` arm are no command,
  whatever path they spell: the word the ``case`` tests and the body of each
  arm are read like any other line;
* an install under an ``if:`` covers only calls under the identical ``if:``
  (``${{ }}`` and spacing aside), and ``success()`` is no condition. An install
  under ``always()`` covers every later call. An install with no ``if:`` covers
  every later call except one that can run after an earlier step failed: an
  ``if:`` holding ``always()``, ``failure()`` or ``cancelled()``;
* each ``nightly`` pin carries a ``# nightly: <why>`` comment of its own step or
  key, naming what the job runs on nightly -- a ``-Z`` flag, miri, cargo fuzz or
  cargo careful -- as its ``run:`` values and ``*FLAGS`` variables show, never
  its keys or step names;
* no ``actions/cache`` step saves ``~/.rustup`` or ``~/.cargo/bin``;
* no tracked file claims loom runs on nightly, and every loom command a doc
  gives is one CI runs.

Workflows are read by PyYAML, so flow mappings, anchors, aliases, merge keys
and quoted keys mean what YAML says; a document PyYAML rejects is a finding.
Some forms the static scan cannot place are findings rather than passes: an
``env`` or ``with`` that is not a mapping, a shell line it cannot tokenize, a
``cd`` target holding ``$`` or a command substitution, a directory it cannot
resolve, a Dockerfile heredoc, a COPY or RUN in exec form (options dropped
first), a COPY of rust-toolchain.toml whose landing it cannot tell, or a
``FROM`` still holding ``$`` once ``ARG`` defaults are expanded. Every other
shell form is left to ``RUSTUP_AUTO_INSTALL``.

PyYAML is the one dependency: every job that runs this suite installs it at one
pin, and without it the import below fails loudly instead of skipping.
"""

from __future__ import annotations

import time
import unittest

from scripts.tests.ci_toolchain_workflow import BUILD_RE, REPO_ROOT, WORKFLOW_DIR, parse, toolchain_file
from scripts.tests.ci_toolchain_shell import _installs_from_the_file
from scripts.tests.ci_toolchain_walk import auto_install_findings
from scripts.tests.ci_toolchain_docker import dockerfile_findings, dockerfiles, loom_nightly_claims, real_findings, workflow_files
from scripts.tests.ci_toolchain_fixture import CHECKOUT, DOC_COMMAND_RE, GUARD_REQUIREMENTS_RE, INSTALL_STEP, ONE_JOB, PYYAML_PIN_RE, RUNS_THIS_GUARD_RE, _ci_loom_commands, _documented_loom_commands, _has, _written_steps
from scripts.tests.ci_toolchain_script_cases import AUTO_INSTALL_ENV, AUTO_INSTALL_JOB, OUTSIDE_TOP_LEVEL, REACHES_THE_FILE, _in_repository
from scripts.tests.ci_toolchain_findings_cases import FindingsTests  # noqa: F401  (collected by discovery)
from scripts.tests.ci_toolchain_script_cases import ScriptAndConditionTests, CaseArmTests  # noqa: F401  (collected by discovery)


class RuntimeBackstopTests(unittest.TestCase):
    """Round 8: every workflow turns rustup's automatic install off, and nothing turns it back on."""

    def test_a_workflow_that_turns_auto_install_off_is_silent(self) -> None:
        self.assertEqual([], auto_install_findings(AUTO_INSTALL_JOB + INSTALL_STEP))
        self.assertEqual([], auto_install_findings("env:\n  RUSTUP_AUTO_INSTALL: 0\n" + ONE_JOB + CHECKOUT))

    def test_a_workflow_that_leaves_auto_install_on_is_refused(self) -> None:
        cases = {
            "no top-level env": ONE_JOB + CHECKOUT,
            "another value": 'env:\n  RUSTUP_AUTO_INSTALL: "1"\n' + ONE_JOB + CHECKOUT,
            "a job env only": ONE_JOB.replace("    steps:\n", '    env:\n      RUSTUP_AUTO_INSTALL: "0"\n    steps:\n') + CHECKOUT,
        }
        for label, text in cases.items():
            with self.subTest(case=label):
                self.assertTrue(_has(auto_install_findings(text), "does not set RUSTUP_AUTO_INSTALL"), label)

    # Rounds 8 and 9: anything past the top-level key that names the variable may set or remove it.
    def test_every_mention_past_the_top_level_key_is_refused(self) -> None:
        with_job_defaults = ONE_JOB.replace("    steps:\n", "    defaults:\n      run:\n        shell: env -u RUSTUP_AUTO_INSTALL bash -e {0}\n    steps:\n")
        cases = {
            "job env": AUTO_INSTALL_ENV + ONE_JOB.replace("    steps:\n", '    env:\n      RUSTUP_AUTO_INSTALL: "1"\n    steps:\n') + CHECKOUT,
            "job env set to 0": AUTO_INSTALL_ENV + ONE_JOB.replace("    steps:\n", '    env:\n      RUSTUP_AUTO_INSTALL: "0"\n    steps:\n') + CHECKOUT,
            "step env": AUTO_INSTALL_JOB + '      - env:\n          RUSTUP_AUTO_INSTALL: ""\n        run: cargo build\n',
            "GITHUB_ENV assignment": AUTO_INSTALL_JOB + '      - run: echo "RUSTUP_AUTO_INSTALL=1" >> "$GITHUB_ENV"\n',
            "rustup set": AUTO_INSTALL_JOB + "      - run: rustup set auto-install enable\n",
            "unset": AUTO_INSTALL_JOB + "      - run: unset RUSTUP_AUTO_INSTALL && cargo build\n",
            "env -u": AUTO_INSTALL_JOB + "      - run: env -u RUSTUP_AUTO_INSTALL cargo build\n",
            "pwsh Remove-Item": AUTO_INSTALL_JOB + "      - shell: pwsh\n        run: Remove-Item Env:RUSTUP_AUTO_INSTALL\n",
            "step shell": AUTO_INSTALL_JOB + "      - shell: env -u RUSTUP_AUTO_INSTALL bash -e {0}\n        run: cargo build\n",
            "job defaults shell": AUTO_INSTALL_ENV + with_job_defaults + CHECKOUT + "      - run: cargo build\n",
            "workflow defaults shell": (AUTO_INSTALL_ENV + "defaults:\n  run:\n    shell: env -u RUSTUP_AUTO_INSTALL bash -e {0}\n"
                                        + ONE_JOB + CHECKOUT),
            "multi-line GITHUB_ENV": (AUTO_INSTALL_JOB + '      - run: |\n          echo "RUSTUP_AUTO_INSTALL<<EOF" >> "$GITHUB_ENV"\n'
                                      '          echo 1 >> "$GITHUB_ENV"\n          echo EOF >> "$GITHUB_ENV"\n'),
            "printf into GITHUB_ENV": AUTO_INSTALL_JOB + "      - run: printf '%s=\\n' RUSTUP_AUTO_INSTALL >> \"$GITHUB_ENV\"\n",
        }
        for label, text in cases.items():
            with self.subTest(case=label):
                found = auto_install_findings(text)
                self.assertTrue(_has(found, OUTSIDE_TOP_LEVEL), found)

    def test_the_top_level_key_itself_is_not_a_mention(self) -> None:
        self.assertEqual([], auto_install_findings(AUTO_INSTALL_JOB + INSTALL_STEP + "      - run: cargo build\n"))

    def test_a_workflow_the_loader_rejects_or_a_bare_composite_action_is_refused(self) -> None:
        self.assertTrue(_has(auto_install_findings(AUTO_INSTALL_JOB + "  - [\n"), "not valid YAML"))
        composite = "runs:\n  using: composite\n  steps:\n    - run: cargo build\n      shell: bash\n"
        self.assertTrue(_has(auto_install_findings(composite), "of a composite action does not set RUSTUP_AUTO_INSTALL"))
        covered = composite.replace("      shell: bash\n", '      shell: bash\n      env:\n        RUSTUP_AUTO_INSTALL: "0"\n')
        self.assertEqual([], auto_install_findings(covered))

    def test_removing_it_from_a_real_workflow_is_refused(self) -> None:
        for workflow in ("ci.yml", "tag-release.yml"):
            with self.subTest(workflow=workflow):
                text = (WORKFLOW_DIR / workflow).read_text(encoding="utf-8")
                line = '  RUSTUP_AUTO_INSTALL: "0"\n'
                self.assertIn(line, text)
                self.assertTrue(_has(auto_install_findings(text.replace(line, "")), "does not set RUSTUP_AUTO_INSTALL"))

    # Round 7, finding 4: a call that can run after a failure is not covered by an install that cannot.
    def test_a_call_that_can_run_after_a_failure_needs_an_install_that_can_too(self) -> None:
        after_failure = ("always()", "failure()", "${{ !cancelled() }}", "cancelled() || github.ref == 'x'")
        for condition in after_failure:
            with self.subTest(build=condition):
                found = _in_repository(INSTALL_STEP + f"      - if: {condition}\n        run: cargo build\n")
                self.assertTrue(_has(found, f"j: step 2 {REACHES_THE_FILE}"), found)
                always = "      - if: always()\n        run: rustup toolchain install --no-self-update --profile minimal\n"
                self.assertEqual([], _in_repository(always + f"      - if: {condition}\n        run: cargo build\n"))
                same = f"      - if: {condition}\n        run: rustup toolchain install --no-self-update --profile minimal\n"
                self.assertEqual([], _in_repository(same + f"      - if: {condition}\n        run: cargo build\n"))
        self.assertEqual([], _in_repository(INSTALL_STEP + "      - if: github.event_name == 'push'\n        run: cargo build\n"))


class RealWorkflowTests(unittest.TestCase):
    # Rounds 3 and 4 (finding 7): every loom command a doc gives is one CI runs.
    def test_every_documented_loom_command_is_one_ci_runs(self) -> None:
        ci = [sorted(command) for command in _ci_loom_commands()]
        self.assertEqual(2, len(ci), ci)
        documented = _documented_loom_commands()
        self.assertLessEqual({"crates/velesdb-core/Cargo.toml", "crates/velesdb-core/tests/loom_tests.rs",
                              "crates/velesdb-core/src/storage/loom_tests.rs", "crates/velesdb-core/src/sync.rs",
                              "docs/CONCURRENCY_MODEL.md"}, {path for path, _, _ in documented})
        for path, number, command in documented:
            with self.subTest(doc=f"{path}:{number}"):
                self.assertIn(sorted(command), ci)

    # Round 4, finding 8: the Dockerfile says what its base image carries.
    def test_the_dockerfile_says_what_its_base_image_carries(self) -> None:
        text = " ".join(line.lstrip("# ").strip() for line in (REPO_ROOT / "Dockerfile").read_text(encoding="utf-8").splitlines())
        self.assertIn("carries rustup and a stable toolchain this build does not use", text)

    # Round 4, finding 9: the dx-timing Dockerfile writes no toolchain version, comments included.
    def test_dx_timing_writes_no_toolchain_version(self) -> None:
        channel, _ = toolchain_file()
        self.assertNotIn(channel, (REPO_ROOT / "scripts" / "dx-timing" / "Dockerfile.rust").read_text(encoding="utf-8"))

    # Round 4: every job that runs this guard installs PyYAML first, at one pin.
    # The pin moved out of the workflows into scripts/requirements-guards.txt:
    # it used to be written inline in three `pip install` lines across two
    # workflows, and "exactly one distinct value" was the only thing keeping
    # them in step. One file makes drift impossible by construction, so what is
    # asserted here is that every job installs FROM that file -- a job that
    # installs nothing still fails -- and that the file pins PyYAML once.
    # `scripts/check_guard_python_pins.py` refuses a workflow that pins it
    # inline again.
    def test_every_job_that_runs_this_guard_installs_pyyaml_at_one_pin(self) -> None:
        requirements, runners = set(), set()
        for path in workflow_files():
            for name, job in parse(path.read_text(encoding="utf-8")).jobs.items():
                for index, step in enumerate(job.steps):
                    if not RUNS_THIS_GUARD_RE.search(step.run):
                        continue
                    runners.add(f"{path.name}::{name}")
                    found = [
                        m.group(1)
                        for s in job.steps[:index]
                        if (m := GUARD_REQUIREMENTS_RE.search(s.run))
                    ]
                    with self.subTest(job=f"{path.name}::{name}"):
                        self.assertTrue(
                            found,
                            "runs this guard without installing the guards' Python "
                            "dependencies first (pip install -r "
                            "scripts/requirements-guards.txt)",
                        )
                    requirements.update(found)
        self.assertLessEqual({"gate-contracts.yml::script-gates", "ci.yml::mcp-doc-contract"}, runners)
        self.assertEqual(1, len(requirements), requirements)

        declared = (REPO_ROOT / "scripts" / "requirements-guards.txt").read_text(encoding="utf-8")
        pins = PYYAML_PIN_RE.findall(declared)
        self.assertEqual(1, len(pins), f"requirements-guards.txt pins PyYAML {len(pins)} times")

    def test_the_toolchain_file_names_a_channel_and_components(self) -> None:
        channel, components = toolchain_file()
        self.assertRegex(channel, r"^\d+\.\d+(\.\d+)?$")
        self.assertTrue(components, "rust-toolchain.toml names no components")

    def test_every_workflow_parses_into_jobs_with_steps(self) -> None:
        workflows = workflow_files()
        self.assertTrue(workflows)
        for path in workflows:
            with self.subTest(workflow=path.name):
                jobs = parse(path.read_text(encoding="utf-8")).jobs
                self.assertTrue(jobs, "no job parsed")
                self.assertTrue(any(job.steps for job in jobs.values()), "no step parsed")

    def test_every_job_parses_as_many_steps_as_it_writes(self) -> None:
        for path in workflow_files():
            with self.subTest(workflow=path.name):
                text = path.read_text(encoding="utf-8")
                parsed = {name: len(job.steps) for name, job in parse(text).jobs.items()}
                self.assertEqual(_written_steps(text), parsed)

    def test_the_python_build_jobs_install_from_the_file_before_pip(self) -> None:
        jobs = parse((WORKFLOW_DIR / "ci.yml").read_text(encoding="utf-8")).jobs
        for name in ("python-integrations", "python-sdk-tests"):
            with self.subTest(job=name):
                steps = jobs[name].steps
                build = next(i for i, s in enumerate(steps) if BUILD_RE.search(s.run) and "./crates/" in s.run)
                install = next((i for i, s in enumerate(steps) if _installs_from_the_file(s.run)), None)
                self.assertIsNotNone(install, "no `rustup toolchain install` from the file")
                self.assertLess(install, build)

    def test_no_workflow_pins_a_toolchain_or_reaches_cargo_before_installing_it(self) -> None:
        report = real_findings()
        self.assertEqual(
            {},
            report,
            "\n".join(f"{wf}: {f}" for wf, found in report.items() for f in found),
        )

    def test_every_dockerfile_that_builds_rust_installs_from_the_file(self) -> None:
        channel, _ = toolchain_file()
        paths = dockerfiles()
        self.assertIn("Dockerfile", [path.relative_to(REPO_ROOT).as_posix() for path in paths])
        for path in paths:
            with self.subTest(dockerfile=path.relative_to(REPO_ROOT).as_posix()):
                self.assertEqual([], dockerfile_findings(path.read_text(encoding="utf-8"), channel))

    # Round 2, finding 3: loom no longer runs on nightly, and no line may say it does.
    def test_no_tracked_file_says_loom_runs_on_nightly(self) -> None:
        claims = loom_nightly_claims()
        self.assertEqual([], claims, "\n".join(claims))


class DocCommandPatternTests(unittest.TestCase):
    """`DOC_COMMAND_RE` reads every tracked doc line, so it must stay linear."""

    def test_a_line_that_nearly_matches_is_rejected_in_linear_time(self) -> None:
        # An unquoted value (`\S+`) overlapped the quoted alternatives on `""`,
        # so each repetition doubled the ways to match: 22 of them took over a
        # second and a doc line with 40 would not return.
        line = "A=" + '"" A=' * 26 + "x"
        started = time.perf_counter()
        self.assertIsNone(DOC_COMMAND_RE.match(line))
        self.assertLess(time.perf_counter() - started, 0.25)

    def test_still_reads_a_documented_loom_command(self) -> None:
        match = DOC_COMMAND_RE.match(
            '//! RUSTFLAGS="--cfg loom" LOOM_MAX_PREEMPTIONS=3 cargo test --lib loom'
        )
        self.assertIsNotNone(match)
        self.assertIn("cargo test --lib loom", match.group(1))


if __name__ == "__main__":
    unittest.main()
