ALTER TABLE public.scarlett_workflow_runs ADD COLUMN IF NOT EXISTS project_id text;
ALTER TABLE public.scarlett_workflow_snapshot ADD COLUMN IF NOT EXISTS project_id text;
CREATE INDEX IF NOT EXISTS scarlett_workflow_runs_project_idx ON public.scarlett_workflow_runs USING btree (workflow_name, project_id, run_id);
DO $migration$
BEGIN
    IF to_regclass('public.factory_run_bindings') IS NOT NULL THEN
        EXECUTE $sql$
            WITH proven AS (
                SELECT r.workflow_name, r.run_id,
                       min(b.org_id) AS org_id, min(b.factory_project_id) AS factory_project_id
                FROM public.scarlett_workflow_runs r
                JOIN public.factory_run_bindings b
                  ON b.thread_id = r."threadId" AND b.resource_id = r."resourceId"
                WHERE r.project_id IS NULL
                  AND r."threadId" IS NOT NULL AND r."resourceId" IS NOT NULL
                GROUP BY r.workflow_name, r.run_id
                HAVING count(*) = count(b.org_id)
                   AND count(*) = count(b.factory_project_id)
                   AND count(DISTINCT b.org_id) = 1
                   AND count(DISTINCT b.factory_project_id) = 1
            )
            UPDATE public.scarlett_workflow_runs r
            SET project_id = proven.factory_project_id
            FROM proven
            JOIN public.factory_projects p
              ON p.org_id = proven.org_id AND p.id::text = proven.factory_project_id
            WHERE r.workflow_name = proven.workflow_name AND r.run_id = proven.run_id
              AND r.project_id IS NULL
        $sql$;
    END IF;
END
$migration$;
WITH single_project AS (
    SELECT min(id::text) AS project_id FROM public.factory_projects HAVING count(*) = 1
)
UPDATE public.scarlett_workflow_runs r
SET project_id = single_project.project_id
FROM single_project
WHERE r.project_id IS NULL;
UPDATE public.scarlett_workflow_snapshot s
SET project_id = r.project_id
FROM public.scarlett_workflow_runs r
WHERE s.workflow_name = r.workflow_name AND s.run_id = r.run_id
  AND s.project_id IS NULL AND r.project_id IS NOT NULL;
