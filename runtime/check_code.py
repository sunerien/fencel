"""Opt-in Docker fixture. Replay only synthetic events to the real pinned CLI."""

import json


def event(kind, **fields):
    return f"event: {kind}\ndata: {json.dumps(dict(type=kind, **fields))}\n\n"


def fixture():
    def respond(_, key, body, beta):
        if key == b"test-expired-key-000":
            return 401, b""
        if key == b"test-forbidden-key-000":
            return 403, b""
        if key == b"test-network-key-000":
            raise OSError
        assert key == b"synthetic-code-secret"
        data = json.loads(body)
        finished = b"toolu_test" in body
        header = dict(
            id="msg_local",
            type="message",
            role="assistant",
            model=data["model"],
            content=[],
            stop_reason=None,
            stop_sequence=None,
            usage=dict(input_tokens=1, output_tokens=1),
        )
        if finished:
            block = dict(type="text", text="")
            delta = dict(type="text_delta", text="Edit complete")
        elif b"tool_result" in body:
            block = dict(type="tool_use", id="toolu_test", name="Bash", input={})
            params = dict(
                command="python3 -I -B project/check.py && echo passed > /tmp/verified",
                description="Run the workspace check",
            )
            delta = dict(type="input_json_delta", partial_json=json.dumps(params))
        else:
            block = dict(type="tool_use", id="toolu_local", name="Edit", input={})
            params = dict(
                file_path="/workspace/project/check.py",
                old_string="",
                new_string="assert 2 + 2 == 4\n",
            )
            delta = dict(type="input_json_delta", partial_json=json.dumps(params))
        result = (
            event("message_start", message=header)
            + event("content_block_start", index=0, content_block=block)
            + event("content_block_delta", index=0, delta=delta)
            + event("content_block_stop", index=0)
            + event(
                "message_delta",
                delta={
                    "stop_reason": "end_turn" if finished else "tool_use",
                    "stop_sequence": None,
                },
                usage={"output_tokens": 8},
            )
            + event("message_stop")
        )
        return 200, result.encode()

    return respond
