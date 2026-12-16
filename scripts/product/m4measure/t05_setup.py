"""T05 product preparation, a separate scope project using the M4 setup chain."""
from pathlib import Path
import setup


class Blocks(setup.Chain):
    def __init__(self, priv, hoh: Path, m4_measure: Path, *, ledger):
        super().__init__(priv, 'scope', hoh, m4_measure, m4_measure, ledger=ledger)

    def build(self, expected: Path) -> str:
        self.prepare()
        proven = self.prove()
        return self.load(proven['approved'])
