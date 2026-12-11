patch = all

$(info patch = $(patch))

ifneq ($(filter hotfix all,$(patch)),)
PATCHES += get_function_proto
PATCHES += check_stack_overflow
endif

apply:
	@cd quickjs $(foreach PATCH,$(PATCHES), && echo '*** $(PATCH) ***' && patch -p1 < ../patches/$(PATCH).patch)

stage:
	@cd quickjs && git add *

diff:
	@cd quickjs && git diff -w

update.%:
	@cd quickjs && git diff -w > ../patches/$*.patch

reset:
	@cd quickjs && git reset --hard HEAD
