"""Fail-closed workflow topology: a failed candidate cannot reach publication."""
from pathlib import Path
import re
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[2]


def load(name):
    return yaml.load((ROOT / '.github/workflows' / name).read_text(), Loader=yaml.BaseLoader)


def ancestors(jobs, job):
    needs = jobs[job].get('needs', [])
    if isinstance(needs, str):
        needs = [needs]
    result = set(needs)
    for dependency in needs:
        result |= ancestors(jobs, dependency)
    return result


class WorkflowSecurity(unittest.TestCase):
    def test_publication_requires_real_candidate_and_artifact_checks(self):
        jobs = load('release.yml')['jobs']
        required = {'validate', 'assurance', 'linux', 'sdist', 'smoke', 'wheel-api', 'macos', 'assemble'}
        for publisher in ['github-release', 'pypi']:
            self.assertTrue(required <= ancestors(jobs, publisher))
            self.assertIn("needs.plan.outputs.dry_run == 'false'", jobs[publisher]['if'])
            self.assertNotIn('always()', jobs[publisher]['if'])
            self.assertNotIn('!cancelled()', jobs[publisher]['if'])
            self.assertIn('environment', jobs[publisher])
        for gate in required:
            self.assertNotIn('continue-on-error', jobs[gate])
        self.assertEqual(jobs['validate']['with']['candidate'], '${{ needs.plan.outputs.candidate }}')
        self.assertEqual(jobs['validate']['uses'], './.github/workflows/candidate-validation.yml')
        text = (ROOT / '.github/workflows/release.yml').read_text()
        self.assertNotIn('--clobber', text)
        self.assertNotIn('gh release upload', text)
        self.assertIn('immutable-releases', text)

    def test_untrusted_forks_cannot_automatically_spend_review_budget(self):
        workflow = load('ocr-review.yml')
        self.assertEqual(set(workflow['on']), {'issue_comment'})
        self.assertEqual(workflow['permissions'], {'contents': 'read'})
        job = workflow['jobs']['code-review']
        self.assertEqual(job['needs'], 'authorize')
        self.assertEqual(job['environment'], 'ocr')
        action = job['steps'][0]['with']
        self.assertEqual(action['review_concurrency'], '1')
        self.assertGreater(int(action['max_tokens_budget']), 0)
        self.assertEqual(action['ocr_version'], '1.14.3')
        self.assertEqual(action['upload_artifacts'], 'false')

    def test_owned_workflows_pin_all_remote_actions(self):
        for name in ['ci.yml', 'candidate-validation.yml', 'release.yml', 'ocr-review.yml', 'live-network.yml']:
            for job in load(name)['jobs'].values():
                for step in job.get('steps', []):
                    if 'uses' in step:
                        self.assertRegex(step['uses'], r'^[^@]+@[0-9a-f]{40}$', name)

    def test_workflow_and_docs_only_changes_are_not_silently_skipped(self):
        for name in ['ci.yml', 'release.yml']:
            workflow = load(name)
            pull_request = workflow['on']['pull_request']
            self.assertNotIn('paths-ignore', pull_request)
            if name == 'release.yml':
                # The release dry run is billed at the macOS rate, so pull requests run it only for
                # packaging and release files. A scheduled run on main must cover everything else.
                self.assertIn('schedule', workflow['on'])
                paths = pull_request['paths']
                self.assertIn('.github/workflows/release.yml', paths)
                self.assertIn('.github/workflows/candidate-validation.yml', paths)
            else:
                self.assertNotIn('paths', pull_request)


if __name__ == '__main__':
    unittest.main()
