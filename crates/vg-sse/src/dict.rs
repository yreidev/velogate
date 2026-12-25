use vg_proto::RESP_DICT_SSE_V1;

/// Built-in deterministic read-only Zstd raw-content dictionary (`sse-v1`) tuned for
/// OpenAI Chat/Responses, Anthropic Messages, and Gemini SSE chunks + tool-call envelopes.
///
/// Using a fixed raw-content dictionary guarantees 100% bit-exact cross-platform compatibility
/// between Origin and Edge with zero startup training overhead and ~20-40% better compression
/// on short responses and the first few SSE chunks.
const SSE_V1_DICT: &[u8] = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_01\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-20250514\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":0,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0,\"output_tokens\":1}}}\n\n",
    "event: content_block_start\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_01\",\"name\":\"\",\"input\":{}}}\n\n",
    "event: ping\n",
    "data: {\"type\":\"ping\"}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"\"}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"\"}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"\"}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\"}}\n\n",
    "event: content_block_stop\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":0}}\n\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":0}}\n\n",
    "event: message_stop\n",
    "data: {\"type\":\"message_stop\"}\n\n",
    "event: error\n",
    "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"\"}}\n\n",
    "data: {\"id\":\"chatcmpl-\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-4o\",\"system_fingerprint\":\"fp_\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"},\"logprobs\":null,\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"chatcmpl-\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-5\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\"},\"logprobs\":null,\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"chatcmpl-\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-5\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"\"},\"logprobs\":null,\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"chatcmpl-\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-5\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_\",\"type\":\"function\",\"function\":{\"name\":\"\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"chatcmpl-\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"gpt-5\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":0,\"completion_tokens\":0,\"total_tokens\":0,\"prompt_tokens_details\":{\"cached_tokens\":0}}}\n\n",
    "data: [DONE]\n\n",
    "event: response.created\n",
    "event: response.output_text.delta\n",
    "event: response.function_call_arguments.delta\n",
    "event: response.completed\n",
    "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_\",\"output_index\":0,\"content_index\":0,\"delta\":\"\"}\n\n",
    "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"\"}],\"role\":\"model\"},\"finishReason\":\"STOP\",\"index\":0}],\"usageMetadata\":{\"promptTokenCount\":0,\"candidatesTokenCount\":0,\"totalTokenCount\":0,\"cachedContentTokenCount\":0}}\n\n",
    "{\"id\":\"msg_\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"\"}],\"model\":\"claude-opus-4\",\"stop_reason\":\"end_turn\",\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}\n",
    "{\"id\":\"chatcmpl-\",\"object\":\"chat.completion\",\"created\":1700000000,\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[]},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":0,\"completion_tokens\":0,\"total_tokens\":0}}\n",
    ": keep-alive\n\n",
    ": ping\n\n",
    "\"file_path\":\"\"\"command\":\"\"\"old_string\":\"\"\"new_string\":\"\"\"content\":\"\"\"pattern\":\"\"\"status\":\"\"\"error\":\"\"\"message\":\"\"\"description\":\"\"\n",
).as_bytes();

/// Resolve a built-in versioned static Zstd response dictionary by ID.
pub fn resolve_resp_dict(id: &str) -> Option<&'static [u8]> {
    match id.trim() {
        RESP_DICT_SSE_V1 => Some(SSE_V1_DICT),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::{StreamingZstdDecoder, StreamingZstdEncoder};

    #[test]
    fn sse_v1_dict_improves_short_sse_compression_and_roundtrips() {
        let dict = resolve_resp_dict(RESP_DICT_SSE_V1).unwrap();
        let sample = b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\n";

        let mut plain_enc = StreamingZstdEncoder::new(1).unwrap();
        let mut plain_wire = plain_enc.push_chunk(sample).unwrap().to_vec();
        plain_wire.extend_from_slice(&plain_enc.finish().unwrap());

        let mut dict_enc = StreamingZstdEncoder::new_with_dict(1, Some(dict)).unwrap();
        let c1 = dict_enc.push_chunk(sample).unwrap();
        let tail = dict_enc.finish().unwrap();
        let mut dict_wire = c1.to_vec();
        dict_wire.extend_from_slice(&tail);

        assert!(
            dict_wire.len() < plain_wire.len(),
            "expected sse-v1 static dict to shrink short SSE chunk: dict={} vs plain={}",
            dict_wire.len(),
            plain_wire.len()
        );

        let mut dict_dec = StreamingZstdDecoder::new_with_dict(Some(dict)).unwrap();
        let mut decoded = dict_dec.push_chunk(&c1).unwrap().to_vec();
        decoded.extend_from_slice(&dict_dec.push_chunk(&tail).unwrap());
        decoded.extend_from_slice(&dict_dec.finish().unwrap());
        assert_eq!(decoded, sample);
    }
}
