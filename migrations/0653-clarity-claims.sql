CREATE OR REPLACE FUNCTION public.clarity_waiting(text,text,text) RETURNS boolean
LANGUAGE sql STABLE STRICT AS $$
    SELECT EXISTS (
        SELECT 1 FROM public.clarity_work w
        WHERE w.org_id=$1 AND w.factory_project_id=$2 AND w.card_id=$3 AND (
            EXISTS (SELECT 1 FROM public.clarity_decisions d
                WHERE d.org_id=w.org_id AND d.factory_project_id=w.factory_project_id
                  AND d.interview_id=w.interview_id AND d.clause=w.clause
                  AND d.resolution->>'state'='needs_owner')
            OR EXISTS (SELECT 1 FROM public.clarity_work p
                WHERE p.org_id=w.org_id AND p.factory_project_id=w.factory_project_id
                  AND p.interview_id=w.interview_id AND p.clause=ANY(w.depends_on)
                  AND NOT EXISTS (SELECT 1 FROM public.factory_work_item_landings l
                    WHERE l.org_id=p.org_id AND l.factory_project_id=p.factory_project_id
                      AND l.work_item_id=p.work_item_id))
        )
    );
$$;
