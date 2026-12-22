import Lake
open Lake DSL

package scarlettVerification where

require veil from git "https://github.com/verse-lab/veil.git" @ "d618dab314bf67d96f78e1ef226e9b2eb45f9080"

lean_lib ScarlettVerification where
  roots := #[`ScarlettVerification]
