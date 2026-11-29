"""Saqima LLDB helpers for generated async state machines."""

import lldb


def _child(value, name):
    child = value.GetChildMemberWithName(name)
    if child.IsValid():
        return child
    return None


def _read(value, name):
    child = _child(value, name)
    if child is None:
        return "?"
    return child.GetValue()


def _format_state(value):
    state = _read(value, "state")
    flags = _read(value, "flags")
    result = _read(value, "result")
    children = []
    index = 0
    while True:
        child = _child(value, "child%d" % index)
        if child is None:
            break
        children.append(child.GetValue())
        index += 1
    text = "Saqima async state=%s flags=%s" % (state, flags)
    if result != "?":
        text += " result=%s" % result
    if children:
        text += " children=[%s]" % ", ".join(children)
    return text


def async_summary(value, internal_dict):
    return _format_state(value)


def saqima_state(debugger, command, result, internal_dict):
    args = command.split()
    if not args:
        result.SetError("usage: saqima-state <pointer-expression>")
        return
    frame = None
    process = debugger.GetSelectedTarget().GetProcess()
    if process.IsValid():
        thread = process.GetSelectedThread()
        if thread.IsValid():
            frame = thread.GetSelectedFrame()
    if frame is None or not frame.IsValid():
        result.SetError("no selected frame")
        return
    value = frame.EvaluateExpression(args[0])
    if not value.IsValid():
        result.SetError("cannot evaluate %s" % args[0])
        return
    if value.GetType().IsPointerType():
        value = value.Dereference()
    if not value.IsValid():
        result.SetError("pointer cannot be dereferenced")
        return
    result.AppendMessage(_format_state(value))


def __lldb_init_module(debugger, internal_dict):
    debugger.HandleCommand(
        "command script add -f %s.saqima_state saqima-state" % __name__
    )
    debugger.HandleCommand(
        'type summary add -x "async\\..*" -s %s.async_summary' % __name__
    )
