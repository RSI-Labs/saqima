"use strict";

// WinDbg JavaScript helpers for Saqima debug builds.
//
// Load once per target:
//   .scriptload <path>\saqima.js
// then use:
//   !saqima_state task
//   !saqima_process child
//   dx @$saqima_state(task)

function __saqima_deref(value)
{
    try
    {
        if (value.state !== undefined || value.pid !== undefined)
        {
            return value;
        }
    }
    catch (error)
    {
        // Fall through to dereference.
    }
    try
    {
        return value.dereference();
    }
    catch (error)
    {
        return value;
    }
}

function __saqima_state(value)
{
    value = __saqima_deref(value);
    let state;
    let flags;
    let result;
    try
    {
        state = value.state;
        flags = value.flags;
    }
    catch (error)
    {
        return "not a Saqima async state (expected async.* pointer)";
    }

    let text = "Saqima async state=" + state + " flags=" + flags;
    try
    {
        result = value.result;
        text += " result=" + result;
    }
    catch (error)
    {
        // Unit-returning async functions have no result field.
    }

    let children = [];
    for (let index = 0; index < 16; index++)
    {
        try
        {
            let child = value["child" + index];
            if (child !== undefined && child !== null)
            {
                children.push(child.toString());
            }
        }
        catch (error)
        {
            break;
        }
    }
    if (children.length > 0)
    {
        text += " children=[" + children.join(", ") + "]";
    }
    return text;
}

function __saqima_process(value)
{
    let handle = value;
    try
    {
        if (value.ptr !== undefined && value.ptr !== null)
        {
            handle = value.ptr;
        }
    }
    catch (error)
    {
        // Not a Child wrapper; assume the argument is already a handle.
    }

    let process;
    try
    {
        process = host.evaluateExpression("((saq_process*)" + handle.toString() + ")");
    }
    catch (error)
    {
        return "cannot resolve Saqima process handle " + handle;
    }
    if (process === undefined || process === null)
    {
        return "null Saqima process handle";
    }
    process = __saqima_deref(process);

    let pid = process.pid;
    let status = process.status;
    let signal = process.term_signal;
    let exited = process.exited;
    let refs = process.refs;
    let freed = process.user_freed;
    return "Saqima process pid=" + pid
        + " state=" + (exited ? "exited" : "running")
        + " status=" + status
        + " signal=" + signal
        + " refs=" + refs
        + " user_freed=" + freed;
}

function initializeScript()
{
    return [
        new host.functionAlias(__saqima_state, "saqima_state"),
        new host.functionAlias(__saqima_process, "saqima_process"),
        new host.apiVersionSupport(1, 8),
    ];
}

function invokeScript()
{
    host.diagnostics.debugLog(
        "Saqima WinDbg helpers loaded. Use !saqima_state <task> and "
        + "!saqima_process <child-or-handle>.\n");
}
