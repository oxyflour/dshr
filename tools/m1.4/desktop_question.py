"""Shared stimulus and event checks for both isolated desktop tests."""
import json

prompt = ('You must ask the user, never choose a color yourself. Call ask_user_question now. '
          'Use <tool_call> and </tool_call> for the function call. Use exactly these arguments: '
          '{"questions":[{"id":"color","header":"Color","question":"Which color?","options":'
          '[{"label":"Red","description":"Red color"},{"label":"Blue","description":"Blue color"}]}]}. '
          'Wait for the tool result.')


def verify_turn(result):
    history = result['history']
    seq = history['appended']
    if (history['endings'] != ['completed'] or history['errorCodes']
            or len(history['calls']) != 1 or len(history['toolEvents']) != 2
            or any(seq.count(k) != 1 for k in ('turn/start', 'tool/call', 'tool/result', 'turn/end'))):
        raise RuntimeError('expected one completed turn with one tool call')
    call, receipt = history['toolEvents']
    model_call = history['calls'][0]
    message = receipt['message']
    if (call['name'] != 'ask_user_question' or model_call['name'] != call['name']
            or model_call['id'] != call['callId'] or message['toolCallId'] != call['callId']
            or json.loads(model_call['arguments']) != json.loads(call['arguments'])
            or message['source']['callId'] != call['callId'] or message['isError'] or message['role'] != 'tool'):
        raise RuntimeError('unexpected question dispatch')
    question, = json.loads(call['arguments'])['questions']
    answer = json.loads(message['content'][0]['text'])
    if (question['id'] != 'color' or question['question'] != 'Which color?'
            or [v['label'] for v in question['options']] != ['Red', 'Blue']
            or answer['answers'] != [dict(id=question['id'], selected=['Blue'])]):
        raise RuntimeError('answer did not match selection')
    return history['replies'][-1]
