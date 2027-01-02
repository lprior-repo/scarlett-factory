ALTER TABLE public.factory_goal_bet_verdicts DROP CONSTRAINT IF EXISTS factory_goal_bet_verdicts_verdict_check;
ALTER TABLE public.factory_goal_bet_verdicts ADD CONSTRAINT factory_goal_bet_verdicts_verdict_check
    CHECK (verdict IN ('confirmed','partial','refuted','inconclusive'));
