#!/bin/bash
# mkcfg.sh FAMILY MODE FAULT -> prints cfg
cat <<CFG
SPECIFICATION Spec
CONSTANTS Family = $1
          Mode = "$2"
          Fault = "$3"
INVARIANTS HTypeOK HMutationsGated HReadsPure HRefusalHasNoEffect HUnavailableHasNoEffect HRequestIdOnce HNoOrphans HNaturalKeyUnique HExternalAtMostOnce HStreamsBounded
PROPERTIES HExternalResolves
POSTCONDITION HEveryOperationServes
CFG
