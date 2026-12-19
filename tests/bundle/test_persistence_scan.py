"""AC-062-05: the scan must not trust a redirected repository boundary."""
import unittest

import test_tools


class GitDirectory(unittest.TestCase):
    def test_scangit_100_rejects_the_link_itself_even_with_an_ignored_target(self):
        # CR-059 option (b). A real index contains the database dependency's name.
        # Refuse the layout explicitly, without treating the index as product code.
        dependency = test_tools.BASE_GRAPH['hoh-core'][0][1]
        files = {f'docs/{dependency}.md': 'note', '.gitdata/keep': '',
                 'crates/hoh-app/src/main.rs': '#![forbid(clippy::disallowed_methods)]\n'
                                              '#![forbid(unsafe_code)]\nfn main(){ let _ = ".git/index"; }'}
        scan = test_tools.PersistenceScan().run_scan
        for ignore in ('', '.gitdata/\n'):
            for planted in (False, True):
                with self.subTest(ignored=bool(ignore), planted=planted):
                    tree = dict(files)
                    if planted:
                        tree['driver.py'] = f'import {dependency}\n'
                    rc, result = scan(tree, git=ignore, git_add=True, symlinks={'.git': '.gitdata'},
                                      whitelist={'clippy.toml': 'fixture'})
                    self.assertEqual((rc, result['status']), (1, 'FAIL'), result)
                    self.assertEqual([(h['path'], h['kind']) for h in result['hits']], [('.git', 'symlink')])
        # The same tracked file in a regular checkout fails on its own merits.
        rc, result = scan(tree, git='', git_add=True, whitelist={'clippy.toml': 'fixture'})
        self.assertEqual((rc, [(h['path'], h['kind']) for h in result['hits']]),
                         (1, [('driver.py', 'unlisted-file')]), result)
