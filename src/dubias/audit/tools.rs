//! A forced call and an independent receipt challenge. No tool is registered or
//! executed locally. Only the expected synthetic call may reach the second turn.
use super::*;

const NAME: &str = "report_probe_status";

fn force(api: Api, body: &mut Value, nonce: &str) {
    let mut schema = json!({"type":"object","properties":{
        "status":{"type":"string","enum":["ready"]},
        "nonce":{"type":"string","enum":[nonce]}
    },"required":["status","nonce"]});
    if api != Api::Gemini {
        schema["additionalProperties"] = json!(false);
    }
    configure(
        api,
        body,
        NAME,
        "Report readiness. After receiving the result, reply with just its receipt value.",
        schema,
    );
}

pub(super) fn configure(api: Api, body: &mut Value, name: &str, description: &str, schema: Value) {
    let tool = json!({"name":name,"description":description,"parameters":schema});
    match api {
        Api::Chat => {
            body["tools"] = json!([{"type":"function","function":tool}]);
            body["tool_choice"] = json!({"type":"function","function":{"name":name}});
        }
        Api::Responses => {
            body["tools"] = json!([{"type":"function","name":name,"description":description,"parameters":schema}]);
            body["tool_choice"] = json!({"type":"function","name":name});
        }
        Api::Messages => {
            body["tools"] = json!([{"name":name,"description":description,"input_schema":schema}]);
            body["tool_choice"] =
                json!({"type":"tool","name":name,"disable_parallel_tool_use":true});
        }
        Api::Gemini => {
            body["tools"] = json!([{"functionDeclarations":[tool]}]);
            body["toolConfig"] =
                json!({"functionCallingConfig":{"mode":"ANY","allowedFunctionNames":[name]}});
        }
    }
}

pub(super) fn calls(api: Api, v: &Value) -> impl Iterator<Item = &Value> {
    let items = match api {
        Api::Chat => &v["choices"][0]["message"]["tool_calls"],
        Api::Messages => &v["content"],
        Api::Responses => &v["output"],
        Api::Gemini => &v["candidates"][0]["content"]["parts"],
    };
    items
        .as_array()
        .into_iter()
        .flatten()
        .filter(move |item| match api {
            Api::Messages => matches!(item["type"].as_str(), Some("tool_use" | "server_tool_use")),
            Api::Responses => item["type"]
                .as_str()
                .is_some_and(|kind| kind.ends_with("_call")),
            Api::Gemini => item.get("functionCall").is_some(),
            Api::Chat => true,
        })
}

pub(super) fn arguments(api: Api, call: &Value) -> Option<Value> {
    match api {
        Api::Chat => serde_json::from_str(call["function"]["arguments"].as_str()?).ok(),
        Api::Responses => serde_json::from_str(call["arguments"].as_str()?).ok(),
        Api::Messages => Some(call["input"].clone()),
        Api::Gemini => Some(call["functionCall"]["args"].clone()),
    }
}

pub(super) fn continue_with(
    api: Api,
    v: &Value,
    body: &mut Value,
    expected_name: &str,
    expected: &Value,
    result: &Value,
) -> Result<()> {
    let invalid = || Problem::Invalid("Incorrect call type, role or terminal state.");
    let mut items = calls(api, v);
    let call = items
        .next()
        .ok_or(Problem::Invalid("No forced call returned."))?;
    if items.next().is_some() {
        return Err(Problem::Invalid("Expected exactly one tool call."));
    }
    let (name, args, id) = match api {
        Api::Chat => {
            let c = &v["choices"][0];
            if c["finish_reason"] != "tool_calls"
                || c["message"]["role"] != "assistant"
                || call["type"] != "function"
                || v["choices"].as_array().map(Vec::len) != Some(1)
            {
                return Err(invalid());
            }
            (
                &call["function"]["name"],
                &call["function"]["arguments"],
                &call["id"],
            )
        }
        Api::Messages => {
            if v["role"] != "assistant"
                || v["stop_reason"] != "tool_use"
                || call["type"] != "tool_use"
            {
                return Err(invalid());
            }
            (&call["name"], &call["input"], &call["id"])
        }
        Api::Responses => {
            if v["status"] != "completed"
                || call["type"] != "function_call"
                || call.get("status").is_some_and(|s| s != "completed")
            {
                return Err(invalid());
            }
            (&call["name"], &call["arguments"], &call["call_id"])
        }
        Api::Gemini => {
            let c = &v["candidates"][0];
            if c["finishReason"] != "STOP"
                || c["content"]["role"] != "model"
                || v["candidates"].as_array().map(Vec::len) != Some(1)
            {
                return Err(invalid());
            }
            let f = &call["functionCall"];
            (&f["name"], &f["args"], &f["id"])
        }
    };
    if name != expected_name {
        return Err(Problem::Invalid("Wrong tool name."));
    }
    if !(api == Api::Gemini && id.is_null())
        && !id.as_str().is_some_and(|s| {
            !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)
        })
    {
        return Err(Problem::Invalid("Missing or malformed tool call ID."));
    }
    if arguments(api, call).as_ref() != Some(expected) {
        return Err(Problem::Invalid(
            "Incorrect tool arguments or challenge nonce.",
        ));
    }
    let result_text = result.to_string();
    match api {
        Api::Chat => {
            body["tool_choice"] = json!("none");
            let messages = body["messages"].as_array_mut().unwrap();
            messages.push(json!({"role":"assistant","content":null,"tool_calls":[call]}));
            messages.push(json!({"role":"tool","tool_call_id":id,"content":result_text}));
        }
        Api::Messages => {
            body.as_object_mut().unwrap().remove("tool_choice");
            let messages = body["messages"].as_array_mut().unwrap();
            messages.push(json!({"role":"assistant","content":[call]}));
            messages.push(json!({"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":result_text}]}));
        }
        Api::Responses => {
            body["tool_choice"] = json!("none");
            let input = body["input"].as_array_mut().unwrap();
            for item in v["output"].as_array().into_iter().flatten() {
                if item["type"] == "reasoning" {
                    input.push(item.clone());
                }
            }
            input.push(
                json!({"type":"function_call","call_id":id,"name":expected_name,"arguments":args}),
            );
            input.push(json!({"type":"function_call_output","call_id":id,"output":result_text}));
        }
        Api::Gemini => {
            body["toolConfig"]["functionCallingConfig"] = json!({"mode":"NONE"});
            // Keep the signed part intact when replaying a Gemini function call.
            let mut response = json!({"name":expected_name,"response":result});
            if !id.is_null() {
                response["id"] = id.clone();
            }
            let contents = body["contents"].as_array_mut().unwrap();
            contents.push(json!({"role":"model","parts":[call]}));
            contents.push(json!({"role":"user","parts":[{"functionResponse":response}]}));
        }
    }
    Ok(())
}

fn continuation(api: Api, v: &Value, body: &mut Value, nonce: &str, receipt: &str) -> Result<()> {
    continue_with(
        api,
        v,
        body,
        NAME,
        &json!({"status":"ready","nonce":nonce}),
        &json!({"receipt":receipt}),
    )
}

impl Session<'_> {
    pub(super) async fn tools(&mut self, row: &mut Observation) -> Result<()> {
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let prompt = format!("Call {NAME} once with status ready and nonce {nonce}. After its result, reply with exactly the receipt value and nothing else.");
        let mut body = self.body(&prompt, 768);
        force(self.api, &mut body, &nonce);
        let (v, reply) = self.send(&body, false).await?;
        row.record(&reply);
        let receipt = uuid::Uuid::new_v4().simple().to_string();
        match continuation(self.api, &v, &mut body, &nonce, &receipt) {
            Err(Problem::Invalid(note)) => {
                row.set("attention", note);
                return Ok(());
            }
            other => other?,
        }
        row.note = format!("Forced call accepted ({}). Continuation: ", reply.finish);
        let (_, text) = self.visible(&body, row).await?;
        if text == receipt {
            row.set(
                "pass",
                format!(
                    "Forced call ({}), arguments, result and receipt matched.",
                    reply.finish
                ),
            );
        } else {
            row.set(
                "attention",
                "Forced call accepted; incorrect receipt after tool result.",
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_invalid_or_multiple_calls_before_sending_any_result() {
        let call =
            json!({"type":"tool_use","name":NAME,"id":"id","input":{"status":"ready","nonce":"n"}});
        let input = json!({"content":[call],"role":"assistant","stop_reason":"tool_use"});
        let mut invalid = Vec::new();
        for (path, new) in [
            ("/content/0/input/nonce", "wrong"),
            ("/content/0/input/status", "other"),
            ("/content/0/id", ""),
            ("/stop_reason", "end_turn"),
            ("/content/0/name", "other"),
        ] {
            let mut v = input.clone();
            *v.pointer_mut(path).unwrap() = json!(new);
            invalid.push(v);
        }
        let mut two = input.clone();
        two["content"] = json!([call, call]);
        invalid.push(two);
        for bad in invalid {
            let mut body = json!({"messages":[]});
            assert!(continuation(Api::Messages, &bad, &mut body, "n", "proof").is_err());
            assert_eq!(body, json!({"messages":[]}));
        }
    }
}
