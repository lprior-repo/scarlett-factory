CREATE OR REPLACE FUNCTION public.scarlett_background_task_event()
RETURNS trigger
LANGUAGE plpgsql
AS $function$
DECLARE
    kind text;
    previous_status text;
    suspended_token bigint;
    notification jsonb;
BEGIN
    IF NEW.org_id IS NULL OR NEW.project_id IS NULL THEN
        RETURN NEW;
    END IF;
    IF TG_OP = 'UPDATE' THEN
        previous_status := OLD.status;
        suspended_token := (EXTRACT(EPOCH FROM COALESCE(OLD."suspendedAtZ" AT TIME ZONE 'UTC', OLD."suspendedAt")) * 1000)::bigint;
        IF NEW.status IS NOT DISTINCT FROM OLD.status THEN
            RETURN NEW;
        END IF;
    END IF;
    kind := CASE
        WHEN previous_status IS NULL AND NEW.status = 'running' THEN 'background-task-running'
        WHEN previous_status = 'pending' AND NEW.status = 'running' THEN 'background-task-running'
        WHEN previous_status = 'suspended' AND NEW.status = 'running' THEN 'background-task-resumed'
        WHEN NEW.status = 'completed' AND previous_status IS DISTINCT FROM 'completed' THEN 'background-task-completed'
        WHEN NEW.status IN ('failed', 'timed_out') AND (previous_status IS NULL OR previous_status NOT IN ('failed', 'timed_out')) THEN 'background-task-failed'
        WHEN NEW.status = 'cancelled' AND previous_status IS DISTINCT FROM 'cancelled' THEN 'background-task-cancelled'
        WHEN NEW.status = 'suspended' AND previous_status IS DISTINCT FROM 'suspended' THEN 'background-task-suspended'
        ELSE NULL
    END;
    IF kind IS NULL THEN
        RETURN NEW;
    END IF;
    notification := jsonb_build_object(
        'orgId', NEW.org_id,
        'projectId', NEW.project_id,
        'taskId', substr(NEW.id, length('ma18:' || encode(convert_to(NEW.org_id, 'UTF8'), 'hex') || ':' || replace(NEW.project_id::text, '-', '') || ':') + 1),
        'kind', kind,
        'startedAt', CASE WHEN kind = 'background-task-running' THEN (EXTRACT(EPOCH FROM COALESCE(NEW."startedAtZ" AT TIME ZONE 'UTC', NEW."startedAt")) * 1000)::bigint END,
        'completedAt', CASE WHEN kind IN ('background-task-completed', 'background-task-failed', 'background-task-cancelled') THEN (EXTRACT(EPOCH FROM COALESCE(NEW."completedAtZ" AT TIME ZONE 'UTC', NEW."completedAt")) * 1000)::bigint END,
        'suspendedAt', CASE WHEN kind = 'background-task-resumed' THEN suspended_token WHEN kind = 'background-task-suspended' THEN (EXTRACT(EPOCH FROM COALESCE(NEW."suspendedAtZ" AT TIME ZONE 'UTC', NEW."suspendedAt")) * 1000)::bigint END
    );
    PERFORM pg_notify('scarlett_background_tasks', notification::text);
    RETURN NEW;
END;
$function$;

DROP TRIGGER IF EXISTS scarlett_background_task_event ON public.scarlett_background_tasks;
DROP TRIGGER IF EXISTS scarlett_background_task_insert_event ON public.scarlett_background_tasks;
DROP TRIGGER IF EXISTS scarlett_background_task_update_event ON public.scarlett_background_tasks;
CREATE TRIGGER scarlett_background_task_insert_event
AFTER INSERT ON public.scarlett_background_tasks
FOR EACH ROW EXECUTE FUNCTION public.scarlett_background_task_event();
CREATE TRIGGER scarlett_background_task_update_event
AFTER UPDATE OF status ON public.scarlett_background_tasks
FOR EACH ROW EXECUTE FUNCTION public.scarlett_background_task_event();
