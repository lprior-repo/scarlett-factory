CREATE OR REPLACE FUNCTION public.scarlett_background_task_event()
RETURNS trigger
LANGUAGE plpgsql
AS $function$
DECLARE
    kind text;
    previous_status text;
    suspended_token bigint;
    payload jsonb;
    notification text;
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
    payload := jsonb_build_object(
        'taskId', substr(NEW.id, length('ma18:' || encode(convert_to(NEW.org_id, 'UTF8'), 'hex') || ':' || replace(NEW.project_id::text, '-', '') || ':') + 1),
        'toolName', NEW.tool_name,
        'toolCallId', NEW.tool_call_id,
        'agentId', NEW.agent_id,
        'runId', NEW.run_id,
        'threadId', NEW.thread_id,
        'resourceId', NEW.resource_id,
        'args', NEW.args,
        'startedAt', CASE WHEN kind = 'background-task-running' THEN (EXTRACT(EPOCH FROM COALESCE(NEW."startedAtZ" AT TIME ZONE 'UTC', NEW."startedAt")) * 1000)::bigint END,
        'resumeData', CASE WHEN kind = 'background-task-resumed' THEN NEW.resume_data END,
        'suspendedAt', CASE WHEN kind = 'background-task-resumed' THEN suspended_token WHEN kind = 'background-task-suspended' THEN (EXTRACT(EPOCH FROM COALESCE(NEW."suspendedAtZ" AT TIME ZONE 'UTC', NEW."suspendedAt")) * 1000)::bigint END,
        'result', CASE WHEN kind = 'background-task-completed' THEN NEW.result END,
        'error', CASE WHEN kind = 'background-task-failed' THEN NEW.error END,
        'completedAt', CASE WHEN kind IN ('background-task-completed', 'background-task-failed', 'background-task-cancelled') THEN (EXTRACT(EPOCH FROM COALESCE(NEW."completedAtZ" AT TIME ZONE 'UTC', NEW."completedAt")) * 1000)::bigint END,
        'suspendPayload', CASE WHEN kind = 'background-task-suspended' THEN NEW.suspend_payload END
    );
    notification := jsonb_build_object('type', kind, 'payload', payload)::text;
    IF octet_length(notification) >= 8000 THEN
        payload := jsonb_build_object(
            'taskId', substr(NEW.id, length('ma18:' || encode(convert_to(NEW.org_id, 'UTF8'), 'hex') || ':' || replace(NEW.project_id::text, '-', '') || ':') + 1),
            'toolName', NEW.tool_name,
            'toolCallId', NEW.tool_call_id,
            'agentId', NEW.agent_id,
            'runId', NEW.run_id,
            'threadId', NEW.thread_id,
            'resourceId', NEW.resource_id,
            'args', 'null'::jsonb,
            'startedAt', CASE WHEN kind = 'background-task-running' THEN (EXTRACT(EPOCH FROM COALESCE(NEW."startedAtZ" AT TIME ZONE 'UTC', NEW."startedAt")) * 1000)::bigint END,
            'resumeData', CASE WHEN kind = 'background-task-resumed' THEN 'null'::jsonb END,
            'suspendedAt', CASE WHEN kind = 'background-task-resumed' THEN suspended_token WHEN kind = 'background-task-suspended' THEN (EXTRACT(EPOCH FROM COALESCE(NEW."suspendedAtZ" AT TIME ZONE 'UTC', NEW."suspendedAt")) * 1000)::bigint END,
            'result', CASE WHEN kind = 'background-task-completed' THEN 'null'::jsonb END,
            'error', CASE WHEN kind = 'background-task-failed' THEN 'null'::jsonb END,
            'completedAt', CASE WHEN kind IN ('background-task-completed', 'background-task-failed', 'background-task-cancelled') THEN (EXTRACT(EPOCH FROM COALESCE(NEW."completedAtZ" AT TIME ZONE 'UTC', NEW."completedAt")) * 1000)::bigint END,
            'suspendPayload', CASE WHEN kind = 'background-task-suspended' THEN 'null'::jsonb END
        );
        notification := jsonb_build_object('type', kind, 'payload', payload)::text;
    END IF;
    IF octet_length(notification) < 8000 THEN
        PERFORM pg_notify('scarlett:background-tasks:' || NEW.org_id || ':' || NEW.project_id, notification);
    END IF;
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
