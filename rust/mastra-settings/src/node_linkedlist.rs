use rquickjs::{Coerced, Ctx, Exception, FromJs, Function, Object, Result, Value};

pub(crate) fn builtin_value<'js>(ctx: Ctx<'js>) -> Result<Value<'js>> {
    let exports = Object::new(ctx.clone())?;
    exports.set("init", Function::new(ctx.clone(), init)?)?;
    exports.set("peek", Function::new(ctx.clone(), peek)?)?;
    exports.set("remove", Function::new(ctx.clone(), remove)?)?;
    exports.set("append", Function::new(ctx.clone(), append)?)?;
    exports.set("isEmpty", Function::new(ctx, is_empty)?)?;
    Ok(exports.into_value())
}

fn init<'js>(list: Object<'js>) -> Result<Object<'js>> {
    let value = list.clone().into_value();
    list.set("_idleNext", value.clone())?;
    list.set("_idlePrev", value)?;
    Ok(list)
}

fn peek<'js>(list: Object<'js>) -> Result<Value<'js>> {
    let previous = list.get::<_, Value>("_idlePrev")?;
    if previous == list.clone().into_value() {
        Ok(Value::new_null(list.ctx().clone()))
    } else {
        list.get("_idlePrev")
    }
}

fn remove<'js>(item: Object<'js>) -> Result<()> {
    let has_next = item.get::<_, Value>("_idleNext")?;
    if truthy(&has_next)? {
        let next = item.get::<_, Value>("_idleNext")?;
        let previous = item.get::<_, Value>("_idlePrev")?;
        set_link(&next, "_idlePrev", &previous)?;
    }
    let has_previous = item.get::<_, Value>("_idlePrev")?;
    if truthy(&has_previous)? {
        let previous = item.get::<_, Value>("_idlePrev")?;
        let next = item.get::<_, Value>("_idleNext")?;
        set_link(&previous, "_idleNext", &next)?;
    }
    item.set("_idleNext", Value::new_null(item.ctx().clone()))?;
    item.set("_idlePrev", Value::new_null(item.ctx().clone()))?;
    Ok(())
}

fn append<'js>(list: Object<'js>, item: Object<'js>) -> Result<()> {
    let next = item.get::<_, Value>("_idleNext")?;
    if truthy(&next)? {
        remove(item.clone())?;
    } else {
        let previous = item.get::<_, Value>("_idlePrev")?;
        if truthy(&previous)? {
            remove(item.clone())?;
        }
    }
    let tail = list.get::<_, Value>("_idleNext")?;
    item.set("_idleNext", tail.clone())?;
    item.set("_idlePrev", list.clone())?;
    let tail = list.get::<_, Value>("_idleNext")?;
    set_link(&tail, "_idlePrev", &item.clone().into_value())?;
    list.set("_idleNext", item)?;
    Ok(())
}

fn is_empty<'js>(list: Object<'js>) -> Result<bool> {
    let next = list.get::<_, Value>("_idleNext")?;
    Ok(next == list.into_value())
}

fn truthy(value: &Value<'_>) -> Result<bool> {
    let Coerced(truthy) = Coerced::<bool>::from_js(value.ctx(), value.clone())?;
    Ok(truthy)
}

fn set_link<'js>(value: &Value<'js>, key: &str, other: &Value<'js>) -> Result<()> {
    if let Some(object) = value.as_object() {
        return object.set(key, other.clone());
    }
    Err(Exception::throw_type(
        value.ctx(),
        "Cannot assign a linked-list property to a primitive",
    ))
}

#[cfg(test)]
mod tests {
    use rquickjs::{Context, Runtime};

    use super::builtin_value;

    #[test]
    fn list_operations_preserve_circular_links_and_order() -> rquickjs::Result<()> {
        let runtime = Runtime::new()?;
        let context = Context::full(&runtime)?;
        context.with(|ctx| {
            ctx.globals().set("linkedlist", builtin_value(ctx.clone())?)?;
            let passed = ctx.eval::<bool, _>(
                r#"
                const list = linkedlist.init({});
                const older = {};
                const newer = {};
                if (!linkedlist.isEmpty(list) || linkedlist.peek(list) !== null) throw new Error("empty");
                linkedlist.append(list, older);
                linkedlist.append(list, newer);
                if (list._idleNext !== newer || list._idlePrev !== older) throw new Error("append order");
                if (older._idlePrev !== newer || older._idleNext !== list) throw new Error("older links");
                if (newer._idlePrev !== list || newer._idleNext !== older) throw new Error("newer links");
                if (linkedlist.peek(list) !== older) throw new Error("peek");
                linkedlist.remove(older);
                if (older._idleNext !== null || older._idlePrev !== null) throw new Error("removed item");
                if (newer._idlePrev !== list || newer._idleNext !== list || list._idlePrev !== newer) throw new Error("removed neighbors");
                linkedlist.remove(newer);
                if (!linkedlist.isEmpty(list) || linkedlist.peek(list) !== null) throw new Error("singleton removal");
                true;
                "#,
            )?;
            assert!(passed);
            Ok(())
        })
    }

    #[test]
    fn append_moves_existing_members_and_remove_is_idempotent() -> rquickjs::Result<()> {
        let runtime = Runtime::new()?;
        let context = Context::full(&runtime)?;
        context.with(|ctx| {
            ctx.globals().set("linkedlist", builtin_value(ctx.clone())?)?;
            let passed = ctx.eval::<bool, _>(
                r#"
                const first = linkedlist.init({});
                const second = linkedlist.init({});
                const a = {};
                const b = {};
                linkedlist.append(first, a);
                linkedlist.append(first, b);
                linkedlist.append(second, a);
                if (first._idleNext !== b || first._idlePrev !== b) throw new Error("move source");
                if (second._idleNext !== a || second._idlePrev !== a) throw new Error("move destination");
                linkedlist.remove(a);
                linkedlist.remove(a);
                if (!linkedlist.isEmpty(second)) throw new Error("idempotent remove");
                linkedlist.append(first, a);
                if (linkedlist.peek(first) !== b || first._idleNext !== a) throw new Error("reappend");
                true;
                "#,
            )?;
            assert!(passed);
            Ok(())
        })
    }

    #[test]
    fn function_nodes_and_malformed_links_follow_javascript_semantics() -> rquickjs::Result<()> {
        let runtime = Runtime::new()?;
        let context = Context::full(&runtime)?;
        context.with(|ctx| {
            ctx.globals().set("linkedlist", builtin_value(ctx.clone())?)?;
            let passed = ctx.eval::<std::string::String, _>(
                r#"
                let stage = "functions";
                try {
                function listNode() {}
                function functionNode() {}
                linkedlist.init(listNode);
                linkedlist.append(listNode, functionNode);
                if (listNode._idleNext !== functionNode || listNode._idlePrev !== functionNode) throw new Error("function node");
                linkedlist.remove(functionNode);
                if (!linkedlist.isEmpty(listNode)) throw new Error("function removal");
                for (const value of [undefined, null, false, 0, -0, NaN, "", 0n]) {
                  const item = { _idleNext: value, _idlePrev: value };
                  linkedlist.remove(item);
                  if (item._idleNext !== null || item._idlePrev !== null) throw new Error("falsy link");
                }
                for (const value of [1, true, "x", Symbol("link"), 1n, 18446744073709551616n]) {
                  const item = { _idleNext: value, _idlePrev: null };
                  let error;
                  try { linkedlist.remove(item); } catch (caught) { error = caught; }
                  if (!(error instanceof TypeError) || item._idleNext !== value || item._idlePrev !== null) throw new Error("truthy primitive link");
                }
                stage = "partial";
                const neighbor = {};
                const item = { _idleNext: neighbor, _idlePrev: 1 };
                let partialError;
                try { linkedlist.remove(item); } catch (caught) { partialError = caught; }
                if (!(partialError instanceof TypeError) || neighbor._idlePrev !== 1 || item._idleNext !== neighbor) throw new Error("ordered partial mutation");
                stage = "malformed";
                const malformedItem = {};
                let malformedError;
                try { linkedlist.append({}, malformedItem); } catch (caught) { malformedError = caught; }
                if (!(malformedError instanceof TypeError)) throw new Error(`malformed type:${malformedError?.name}:${malformedError?.message}`);
                if (malformedItem._idlePrev === undefined) throw new Error("malformed mutation");
                "passed";
                } catch (caught) { `${stage}:${caught.name}:${caught.message}`; }
                "#,
            )?;
            assert_eq!(passed, "passed");
            Ok(())
        })
    }

    #[test]
    fn proxy_access_order_matches_internal_link_operations() -> rquickjs::Result<()> {
        let runtime = Runtime::new()?;
        let context = Context::full(&runtime)?;
        context.with(|ctx| {
            ctx.globals().set("linkedlist", builtin_value(ctx.clone())?)?;
            let passed = ctx.eval::<bool, _>(
                r#"
                const accessorOrder = [];
                const accessorPrevious = { set _idleNext(value) { accessorOrder.push("prev:set-next"); } };
                const accessorNext = { set _idlePrev(value) { accessorOrder.push("next:set-prev"); } };
                const accessorItem = {
                  get _idleNext() { accessorOrder.push("item:get-next"); return accessorNext; },
                  get _idlePrev() { accessorOrder.push("item:get-prev"); return accessorPrevious; },
                  set _idleNext(value) { accessorOrder.push("item:set-next"); },
                  set _idlePrev(value) { accessorOrder.push("item:set-prev"); },
                };
                linkedlist.remove(accessorItem);
                const accessorExpected = [
                  "item:get-next", "item:get-next", "item:get-prev", "next:set-prev",
                  "item:get-prev", "item:get-prev", "item:get-next", "prev:set-next",
                  "item:set-next", "item:set-prev",
                ];
                if (JSON.stringify(accessorOrder) !== JSON.stringify(accessorExpected)) throw new Error(`accessor:${JSON.stringify(accessorOrder)}`);
                const order = [];
                const previous = new Proxy({}, { set(target, key, value) { order.push(`prev:${key}`); target[key] = value; return true; } });
                const next = new Proxy({}, { set(target, key, value) { order.push(`next:${key}`); target[key] = value; return true; } });
                const item = new Proxy({}, {
                  get(target, key) {
                    if (key === "_idleNext") { order.push("item:get-next"); return next; }
                    if (key === "_idlePrev") { order.push("item:get-prev"); return previous; }
                    return Reflect.get(target, key);
                  },
                  set(target, key, value) { order.push(`item:set-${key}`); return Reflect.set(target, key, value); },
                });
                linkedlist.remove(item);
                const removeExpected = [
                  "item:get-next", "item:get-next", "item:get-prev", "next:_idlePrev",
                  "item:get-prev", "item:get-prev", "item:get-next", "prev:_idleNext",
                  "item:set-_idleNext", "item:set-_idlePrev",
                ];
                if (JSON.stringify(order) !== JSON.stringify(removeExpected)) throw new Error(`remove:${JSON.stringify(order)}`);
                order.length = 0;
                const tail = new Proxy({}, { set(target, key, value) { order.push(`tail:${key}`); target[key] = value; return true; } });
                const list = new Proxy({}, {
                  get(target, key) { if (key === "_idleNext") { order.push("list:get-next"); return tail; } return Reflect.get(target, key); },
                  set(target, key, value) { order.push(`list:set-${key}`); return Reflect.set(target, key, value); },
                });
                linkedlist.append(list, item);
                const appendExpected = [
                  "item:get-next", "item:get-next", "item:get-next", "item:get-prev", "next:_idlePrev",
                  "item:get-prev", "item:get-prev", "item:get-next", "prev:_idleNext",
                  "item:set-_idleNext", "item:set-_idlePrev", "list:get-next", "item:set-_idleNext",
                  "item:set-_idlePrev", "list:get-next", "tail:_idlePrev", "list:set-_idleNext",
                ];
                if (JSON.stringify(order) !== JSON.stringify(appendExpected)) throw new Error(`append:${JSON.stringify(order)}`);
                let peekCalls = 0;
                const peekValue = {};
                const peekList = new Proxy({}, {
                  get(target, key) {
                    if (key === "_idlePrev") { peekCalls++; return peekCalls === 1 ? {} : peekValue; }
                    return Reflect.get(target, key);
                  },
                });
                if (linkedlist.peek(peekList) !== peekValue || peekCalls !== 2) throw new Error("peek access count");
                true;
                "#,
            )?;
            assert!(passed);
            Ok(())
        })
    }
}
