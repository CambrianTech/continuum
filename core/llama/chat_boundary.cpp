// The model's own chat handling (llama.cpp common/chat): one turn is upstream's common_chat_session, built with the
// model's vocabulary. It owns the prompt, the template's parser (its markers matched by token id, the generation
// prompt tokenized ahead of her ids) and the sampling the template asks for; nothing of it is re-derived here. What
// it makes is read through accessors (views into the session, never serialized), and what she wrote reaches its
// parser as her ids. Exceptions terminate on this side of the Rust FFI boundary.
#include "chat-origin.h"
#include "chat.h"
#include "common.h"
#include "sampling.h"

#include <algorithm>
#include <cstdio>
#include <exception>
#include <set>
#include <stdexcept>
#include <string>
#include <vector>

struct continuum_chat {
    common_chat_templates_ptr templates;
    // The model's vocabulary: a template's parser matches its markers (`<tool_call>`, `<think>`) by token id
    // (upstream 1014775c8, token-aware parsing), so a render parses her ids, never her text alone.
    const llama_vocab *vocab;
};

// What every call hands back: its result (a handle) or the native error text.
struct continuum_chat_reply {
    void *out;
    char error[512];
};

// What the model has written so far, by length (no terminator), and whether the stream continues.
// What she said: her text, and the ids whose pieces spell it (they may run past it: a trimmed stop, a character cut
// at her cap).
struct continuum_chat_utterance {
    const char *text;
    size_t length;
    const int32_t *ids;
    size_t n_ids;
};

// A view into a native object, valid while that object lives.
struct continuum_chat_view {
    const char *text;
    size_t length;
};

static continuum_chat_view view_of(const std::string &text) noexcept {
    return {text.data(), text.size()};
}

// One rendered request: what the sampler and the caller need once, and the parser every update uses.
struct continuum_chat_range { size_t begin, end; uint32_t message; };
struct continuum_chat_render {
    common_chat_session session;
    // Null only for the content-only render a boundary test builds, which has no markers to match.
    const llama_vocab *vocab;
    // The session's prompt as one text, made once: the prompt the engine decodes from.
    std::string prompt;
    std::vector<continuum_chat_range> shown;
};

// What her render's parser read from her: content, reasoning and her calls (each call's arguments the JSON text the
// template's parser assembled, typed by her tool's schema).
struct continuum_chat_message {
    common_chat_msg msg;
};

static void report(continuum_chat_reply *reply, const char *what) noexcept {
    std::snprintf(reply->error, sizeof(reply->error), "%s", what);
}

template<class Work>
static int guarded(Work work, continuum_chat_reply *reply) noexcept {
    try {
        work();
        return 0;
    } catch (const std::exception &failure) {
        report(reply, failure.what());
    } catch (...) {
        report(reply, "unknown C++ exception");
    }
    return 1;
}

// The reasoning formats the Rust side names; anything else is refused, never defaulted.
static common_reasoning_format reasoning_format(int code) {
    switch (code) {
        case 0: return COMMON_REASONING_FORMAT_NONE;
        case 1: return COMMON_REASONING_FORMAT_AUTO;
        case 2: return COMMON_REASONING_FORMAT_DEEPSEEK;
        case 3: return COMMON_REASONING_FORMAT_DEEPSEEK_LEGACY;
        default: throw std::invalid_argument("unknown reasoning format");
    }
}

// The model's templates; `override_template` (nullable) replaces the GGUF's own.
extern "C" int continuum_chat_init(const llama_model *model, const char *override_template,
        continuum_chat_reply *reply) noexcept {
    return guarded([&] {
        auto templates = common_chat_templates_init(model, override_template ? override_template : "");
        reply->out = new continuum_chat{std::move(templates), llama_model_get_vocab(model)};
    }, reply);
}

extern "C" void continuum_chat_free(continuum_chat *chat) noexcept {
    delete chat;
}

// Render an OpenAI-shaped request: {"messages":[...], "tools":[...], "tool_choice":"auto",
// "json_schema":{...}|null, "grammar":"", "enable_thinking":bool, "add_generation_prompt":bool,
// "parallel_tool_calls":bool}, under `reasoning` (see reasoning_format).
extern "C" int continuum_chat_render_messages(const continuum_chat *chat, const char *request, int reasoning, const uint32_t *shown, size_t count,
        continuum_chat_reply *reply) noexcept {
    return guarded([&] {
        const auto in = common_json::parse(request);
        common_chat_templates_inputs inputs;
        inputs.messages = common_chat_msgs_parse_oaicompat(in.at("messages"));
        if (count && (!shown || count > inputs.messages.size() || inputs.messages.size() != in.at("messages").size())) {
            throw std::invalid_argument("invalid shown descriptor");
        }
        for (size_t i=0; i<count; ++i) inputs.occurrences.push_back({shown[i]});
        if (in.contains("tools") && !in.at("tools").is_null()) {
            inputs.tools = common_chat_tools_parse_oaicompat(in.at("tools"));
        }
        if (in.contains("tail_tools") && !in.at("tail_tools").is_null()) {
            inputs.tail_tools = common_chat_tools_parse_oaicompat(in.at("tail_tools"));
        }
        // Absent only when she carries no tools, where OpenAI's contract reads it as "auto"; upstream resolves a
        // named choice against her tools (8b8de44c2).
        inputs.tool_choice = common_chat_tool_choice_parse_oaicompat(in.value("tool_choice", common_json("auto")), inputs.tools);
        if (in.contains("json_schema") && !in.at("json_schema").is_null()) {
            inputs.json_schema = in.at("json_schema").dump();
        }
        inputs.grammar = in.value("grammar", std::string());
        inputs.enable_thinking = in.value("enable_thinking", true);
        inputs.reasoning_format = reasoning_format(reasoning);
        inputs.add_generation_prompt = in.value("add_generation_prompt", true);
        inputs.parallel_tool_calls = in.value("parallel_tool_calls", false);
        inputs.use_jinja = true;

        auto session = common_chat_session(chat->templates.get(), chat->vocab, inputs);
        std::string prompt = session.prompt().str();
        std::vector<continuum_chat_range> spans;
        if (count) {
            size_t at = 0;
            for (const auto &part : session.prompt().parts) {
                const size_t end = at + part.text.size();
                const auto index = chat_origin::decode(part.mark);
                if (end > at && !part.is_media() && index < inputs.messages.size() &&
                    std::binary_search(shown,shown+count,index) && part.text == inputs.messages[index].content) {
                    spans.push_back({at, end, index});
                }
                at = end;
            }
        }
        reply->out = new continuum_chat_render{std::move(session), chat->vocab, std::move(prompt), std::move(spans)};
    }, reply);
}

extern "C" void continuum_chat_render_free(continuum_chat_render *render) noexcept {
    delete render;
}

// The prompt the engine decodes from, its generation prompt, and the template's extra stops.
extern "C" continuum_chat_view continuum_chat_render_prompt(const continuum_chat_render *render) noexcept {
    return view_of(render->prompt);
}

extern "C" continuum_chat_view continuum_chat_render_generation_prompt(const continuum_chat_render *render) noexcept {
    return view_of(render->session.generation_prompt());
}

extern "C" size_t continuum_chat_render_stop_count(const continuum_chat_render *render) noexcept {
    return render->session.additional_stops().size();
}

// Stop `at` (< continuum_chat_render_stop_count).
extern "C" continuum_chat_view continuum_chat_render_stop(const continuum_chat_render *render, size_t at) noexcept {
    return view_of(render->session.additional_stops()[at]);
}

// What she said as the parser reads it: each id with its piece, cut where her text ends, fed as llama-server feeds
// its parser (`accept_special_token`): a token the session preserves (its format's markers, `</think>`, `<tool_call>`)
// keeps its text; every other token renders without specials, as Model::piece_into rendered her text. So a preserved
// CONTROL token is absent from her text and present here. Qwen4 made its markers control tokens; rendered empty they
// were dropped with their ids (`append` skips an empty piece), and every turn read as reasoning with no answer and no
// call (the M5 on 4cbe6dfb52, 2026-12-11: think-ended 123 of 123 turns). Her text that her ids do not spell is
// refused: the engine handed the parse two different answers.
static common_chat_input said_input(const continuum_chat_render *render, const continuum_chat_utterance *said) {
    const std::string text(said->text, said->length);
    if (render->vocab == nullptr) {
        return common_chat_input(text);
    }
    common_params_sampling sampling;
    render->session.apply_sampling(sampling);
    const std::set<llama_token> &preserved = sampling.preserved_tokens;
    common_chat_input input;
    // Bytes of her text her ids have spelled. An id whose piece would run past her text's end (a trimmed stop) is not
    // hers to parse; a marker with no text of its own after her last byte (`</tool_call>` closing her call) is.
    size_t spelled = 0;
    for (size_t at = 0; at < said->n_ids; ++at) {
        const llama_token id = said->ids[at];
        const std::string piece = common_token_to_piece(render->vocab, id, false);
        if (spelled == text.size() && !piece.empty()) {
            break;
        }
        // a character her cap cut ends inside its piece: the text keeps the bytes it holds
        const size_t kept = std::min(piece.size(), text.size() - spelled);
        if (text.compare(spelled, kept, piece, 0, kept) != 0) {
            break;
        }
        spelled += kept;
        if (piece.empty() && preserved.count(id) != 0) {
            input.append(common_token_to_piece(render->vocab, id, true), id);
        } else {
            input.append(piece.substr(0, kept), id);
        }
    }
    if (spelled != text.size()) {
        throw std::invalid_argument("her text is not what her " + std::to_string(said->n_ids) + " ids spell (" +
            std::to_string(text.size()) + " text bytes, " + std::to_string(spelled) + " spelled)");
    }
    return input;
}

// Her finished turn read by the session's parser. The session finishes once (upstream asserts it), so the Rust handle
// that calls this is consumed by it.
extern "C" int continuum_chat_render_finish(continuum_chat_render *render, const continuum_chat_utterance *said,
        continuum_chat_reply *reply) noexcept {
    return guarded([&] {
        reply->out = new continuum_chat_message{render->session.finish(said_input(render, said))};
    }, reply);
}

extern "C" continuum_chat_view continuum_chat_message_content(const continuum_chat_message *message) noexcept {
    return view_of(message->msg.content);
}

extern "C" continuum_chat_view continuum_chat_message_reasoning(const continuum_chat_message *message) noexcept {
    return view_of(message->msg.reasoning_content);
}

extern "C" size_t continuum_chat_message_call_count(const continuum_chat_message *message) noexcept {
    return message->msg.tool_calls.size();
}

// Call `at` (< continuum_chat_message_call_count): its id (empty when the template names none), name and arguments.
extern "C" continuum_chat_view continuum_chat_message_call_id(const continuum_chat_message *message, size_t at) noexcept {
    return view_of(message->msg.tool_calls[at].id);
}

extern "C" continuum_chat_view continuum_chat_message_call_name(const continuum_chat_message *message, size_t at) noexcept {
    return view_of(message->msg.tool_calls[at].name);
}

extern "C" continuum_chat_view continuum_chat_message_call_arguments(const continuum_chat_message *message, size_t at) noexcept {
    return view_of(message->msg.tool_calls[at].arguments);
}

extern "C" void continuum_chat_message_free(continuum_chat_message *message) noexcept {
    delete message;
}

// A content-only render without a model, for tests of the boundary itself (upstream's content-only
// parser is pure content: reasoning is a template's, so it takes no reasoning format).
extern "C" int continuum_chat_render_content_only(continuum_chat_reply *reply) noexcept {
    return guarded([&] {
        reply->out = new continuum_chat_render{common_chat_session(), nullptr, std::string(), {}};
    }, reply);
}

// A turn's sampler: llama.cpp's common_sampler, the object llama-server sampled every turn with. It
// owns the grammar (applied only outside her reasoning, accepted only for what it applies to), the
// generation-prompt prefill, the reasoning budget, and the distribution chain, so the engine never
// re-implements any of them (the M5, 2026-11-21: residents moved in-process sampled with no tool
// grammar, wrote calls with undeclared parameters, and the render's parser dropped every one).
struct continuum_turn_sampler {
    common_sampler *sampler;
    ~continuum_turn_sampler() { common_sampler_free(sampler); }
};

// The knobs a request states; everything else is llama.cpp's default, as llama-server ran it.
struct continuum_sampling_knobs {
    float temperature;
    int32_t top_k;
    float top_p;
    float repeat_penalty;
};

static common_params_sampling knobbed(const continuum_sampling_knobs *knobs) {
    common_params_sampling params;
    params.temp = knobs->temperature;
    params.top_k = knobs->top_k;
    params.top_p = knobs->top_p;
    params.penalty_repeat = knobs->repeat_penalty;
    return params;
}

static void made(const llama_model *model, common_params_sampling &params, continuum_chat_reply *reply) {
    common_sampler *sampler = common_sampler_init(model, params);
    if (sampler == nullptr) {
        throw std::runtime_error("llama.cpp made no sampler for these parameters");
    }
    reply->out = new continuum_turn_sampler{sampler};
}

// The sampler `render` asks for its turn: the session's own sampling (upstream's apply_sampling: the tool-call grammar,
// its lazy triggers as tokens, the preserved tokens and the generation prompt), and a reasoning budget of
// `turn->think_budget` tokens bounded by the template's thinking tags (< 0: the model's default, unbounded).
struct continuum_turn_sampling {
    continuum_sampling_knobs knobs;
    int32_t think_budget;
};

extern "C" int continuum_turn_sampler_from_render(const llama_model *model, const continuum_chat_render *render,
        const continuum_turn_sampling *turn, continuum_chat_reply *reply) noexcept {
    return guarded([&] {
        const llama_vocab *vocab = llama_model_get_vocab(model);
        const auto &session = render->session;
        auto params = knobbed(&turn->knobs);
        session.apply_sampling(params);
        if (params.grammar_lazy && params.grammar_triggers.empty()) {
            throw std::runtime_error("the template's lazy grammar names no trigger");
        }
        if (!session.thinking_end_tags().empty()) {
            params.reasoning_budget_tokens = turn->think_budget;
            params.reasoning_budget_start = common_tokenize(vocab, session.thinking_start_tag(), false, true);
            for (const auto &tag : session.thinking_end_tags()) {
                if (!tag.empty()) {
                    params.reasoning_budget_end.push_back(common_tokenize(vocab, tag, false, true));
                }
            }
            if (!params.reasoning_budget_end.empty()) {
                params.reasoning_budget_forced = params.reasoning_budget_end.front();
            }
        }
        made(model, params, reply);
    }, reply);
}

// A sampler for a turn with no chat render (the media path): the knobs, and `grammar` when the
// request demands a shape (nullable).
extern "C" int continuum_turn_sampler_plain(const llama_model *model, const continuum_sampling_knobs *knobs,
        const char *grammar, continuum_chat_reply *reply) noexcept {
    return guarded([&] {
        auto params = knobbed(knobs);
        if (grammar != nullptr && grammar[0] != '\0') {
            params.grammar = common_grammar(COMMON_GRAMMAR_TYPE_OUTPUT_FORMAT, grammar);
        }
        made(model, params, reply);
    }, reply);
}

// Her next token from output `idx` of the last decode, accepted into every stage that tracks what
// she wrote (the grammar, the reasoning budget, the penalties). LLAMA_TOKEN_NULL when a stage
// refused, with why in `reply`.
extern "C" llama_token continuum_turn_sampler_sample(continuum_turn_sampler *turn, llama_context *ctx, int32_t idx,
        continuum_chat_reply *reply) noexcept {
    llama_token next = LLAMA_TOKEN_NULL;
    const int refused = guarded([&] {
        next = common_sampler_sample(turn->sampler, ctx, idx);
        common_sampler_accept(turn->sampler, next, true);
    }, reply);
    return refused == 0 ? next : LLAMA_TOKEN_NULL;
}

// `token` accepted into every stage as her own (the grammar included), without a decode: nonzero, with why in `reply`,
// when a stage refuses it. The grammar refuses by throwing once its trigger has fired and no rule admits the token,
// so a sequence of these says which calls a render's sampler lets her write. No turn calls it; a validator does.
extern "C" int continuum_turn_sampler_accept(continuum_turn_sampler *turn, llama_token token, continuum_chat_reply *reply) noexcept {
    return guarded([&] { common_sampler_accept(turn->sampler, token, true); }, reply);
}

extern "C" void continuum_turn_sampler_free(continuum_turn_sampler *turn) noexcept {
    delete turn;
}

extern "C" size_t continuum_chat_ranges(const continuum_chat_render *r, const continuum_chat_range **out) noexcept { *out = r->shown.data(); return r->shown.size(); }
