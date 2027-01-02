WITH ranked AS (
    SELECT id,
           row_number() OVER (
               PARTITION BY "experimentId", "itemId", COALESCE(attempt, 0)
               ORDER BY (attempt IS NULL), "createdAt", id
           ) AS position,
           max(COALESCE(attempt, 0)) OVER (PARTITION BY "experimentId", "itemId") AS highest
    FROM public.scarlett_experiment_results
)
UPDATE public.scarlett_experiment_results result
SET attempt = ranked.highest + ranked.position - 1
FROM ranked
WHERE ranked.id = result.id AND ranked.position > 1;

CREATE UNIQUE INDEX IF NOT EXISTS scarlett_experiment_results_item_attempt_idx
    ON public.scarlett_experiment_results ("experimentId", "itemId", (COALESCE(attempt, 0)));

CREATE INDEX IF NOT EXISTS scarlett_experiments_dataset_idx
    ON public.scarlett_experiments ("datasetId");
