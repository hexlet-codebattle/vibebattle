import contextlib
import json
import sys

protocol = sys.stdout

def send(value):
    print(json.dumps(value, separators=(",", ":")), file=protocol, flush=True)

def report(error, code):
    line = getattr(error, "lineno", None)
    trace = error.__traceback__
    while trace:
        if trace.tb_frame.f_code.co_filename == "submission.py":
            line = trace.tb_lineno
        trace = trace.tb_next
    send({"error": code, "line": line})

with contextlib.redirect_stdout(sys.stderr):
    try:
        source = json.loads(sys.stdin.readline())["source"]
        module = {}
        exec(compile(source, "submission.py", "exec"), module)
        decide = module.get("decide")
        if not callable(decide):
            send({"error": "missing_entry_point"})
            sys.exit(0)
    except SyntaxError as error:
        report(error, "syntax_error")
        sys.exit(0)
    except Exception as error:
        report(error, "load_error")
        sys.exit(0)

    send({"ready": True})
    for line in sys.stdin:
        try:
            observation = json.loads(line)
            send({"action": decide(observation)})
        except Exception as error:
            report(error, "bot_error")
            break
