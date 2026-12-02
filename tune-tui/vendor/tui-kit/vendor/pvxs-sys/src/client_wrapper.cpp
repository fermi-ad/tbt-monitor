// Copyright 2026 Tine Zata
// SPDX-License-Identifier: MPL-2.0
// client_wrapper.cpp - C++ client wrapper layer for PVXS

#include "wrapper.h"
#include <sstream>
#include <chrono>
#include <thread>
#include <pvxs/log.h>

namespace pvxs_wrapper {

    // ============================================================================
    // ValueWrapper implementation
    // ============================================================================

    std::string ValueWrapper::get_field_string(const std::string& field_name) const {
        if (!value_.valid()) {
            throw PvxsError("Value is not valid");
        }
        
        try {
            auto field = value_[field_name];
            if (!field.valid()) {
                throw PvxsError("Field '" + field_name + "' not found");
            }
            return field.as<std::string>();
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error getting field '") + field_name + "': " + e.what());
        }
    }

    double ValueWrapper::get_field_double(const std::string& field_name) const {
        if (!value_.valid()) {
            throw PvxsError("Value is not valid");
        }
        
        try {
            auto field = value_[field_name];
            if (!field.valid()) {
                throw PvxsError("Field '" + field_name + "' not found");
            }
            return field.as<double>();
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error getting field '") + field_name + "': " + e.what());
        }
    }

    int32_t ValueWrapper::get_field_int32(const std::string& field_name) const {
        if (!value_.valid()) {
            throw PvxsError("Value is not valid");
        }
        
        try {
            auto field = value_[field_name];
            if (!field.valid()) {
                throw PvxsError("Field '" + field_name + "' not found");
            }
            return field.as<int32_t>();
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error getting field '") + field_name + "': " + e.what());
        }
    }

    std::string ValueWrapper::to_string() const {
        if (!value_.valid()) {
            return "(invalid)";
        }
        
        try {
            std::ostringstream ss;
            ss << value_;
            return ss.str();
        } catch (const std::exception& e) {
            return std::string("Error converting to string: ") + e.what();
        }
    }

    std::int16_t ValueWrapper::get_field_enum(const std::string& field_name) const {
        if (!value_.valid()) {
            throw PvxsError("Value is not valid");
        }
        
        try {
            auto field = value_[field_name];
            if (!field.valid()) {
                throw PvxsError("Field '" + field_name + "' not found");
            }
            return field.as<std::int16_t>();
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error getting field '") + field_name + "': " + e.what());
        }
    }

    // ---- NTNDArray support (from camera-hub-tui) --------------------
    //
    // The NTNDArray `value` field is a union. Rather than introspecting it,
    // we probe the eleven standard member paths; exactly one is valid at a
    // time. Probing by path uses only `operator[]` and `valid()`, which keeps
    // this independent of union-introspection API details.

    namespace {
        struct NtNdArrayMember {
            const char* path;
            int32_t data_type;   // NDDataType_t, -1 for boolean (not an image type)
            size_t element_size;
        };

        // Order matters only for probing cost, not correctness.
        const NtNdArrayMember NTNDARRAY_MEMBERS[] = {
            {"value->ubyteValue",  1, 1},
            {"value->byteValue",   0, 1},
            {"value->ushortValue", 3, 2},
            {"value->shortValue",  2, 2},
            {"value->uintValue",   5, 4},
            {"value->intValue",    4, 4},
            {"value->ulongValue",  7, 8},
            {"value->longValue",   6, 8},
            {"value->floatValue",  8, 4},
            {"value->doubleValue", 9, 8},
        };

        // Find the selected union member, if any.
        const NtNdArrayMember* selected_member(const pvxs::Value& value) {
            for (const auto& member : NTNDARRAY_MEMBERS) {
                auto field = value[member.path];
                if (field.valid()) {
                    return &member;
                }
            }
            return nullptr;
        }

        // Copy a typed array out as raw bytes in host order.
        template <typename T>
        void append_as_bytes(const pvxs::Value& field, rust::Vec<uint8_t>& out) {
            auto arr = field.as<pvxs::shared_array<const T>>();
            const auto* raw = reinterpret_cast<const uint8_t*>(arr.data());
            const size_t bytes = arr.size() * sizeof(T);
            out.reserve(bytes);
            for (size_t i = 0; i < bytes; ++i) {
                out.push_back(raw[i]);
            }
        }
    } // namespace

    int32_t ValueWrapper::get_ntndarray_data_type() const {
        if (!value_.valid()) {
            return -1;
        }
        const auto* member = selected_member(value_);
        return member ? member->data_type : -1;
    }

    rust::Vec<uint8_t> ValueWrapper::get_ntndarray_bytes() const {
        rust::Vec<uint8_t> out;
        if (!value_.valid()) {
            throw PvxsError("Value is not valid");
        }
        const auto* member = selected_member(value_);
        if (!member) {
            throw PvxsError("NTNDArray value union has no selected member");
        }
        auto field = value_[member->path];
        try {
            switch (member->data_type) {
                case 0: append_as_bytes<int8_t>(field, out); break;
                case 1: append_as_bytes<uint8_t>(field, out); break;
                case 2: append_as_bytes<int16_t>(field, out); break;
                case 3: append_as_bytes<uint16_t>(field, out); break;
                case 4: append_as_bytes<int32_t>(field, out); break;
                case 5: append_as_bytes<uint32_t>(field, out); break;
                case 6: append_as_bytes<int64_t>(field, out); break;
                case 7: append_as_bytes<uint64_t>(field, out); break;
                case 8: append_as_bytes<float>(field, out); break;
                case 9: append_as_bytes<double>(field, out); break;
                default:
                    throw PvxsError("unsupported NTNDArray element type");
            }
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error reading NTNDArray payload: ") + e.what());
        }
        return out;
    }

    int32_t ValueWrapper::get_ntndarray_ndim() const {
        if (!value_.valid()) {
            return 0;
        }
        try {
            auto dim = value_["dimension"];
            if (!dim.valid()) {
                return 0;
            }
            auto arr = dim.as<pvxs::shared_array<const pvxs::Value>>();
            return static_cast<int32_t>(arr.size());
        } catch (const std::exception&) {
            return 0;
        }
    }

    int32_t ValueWrapper::get_ntndarray_dim_size(int32_t index) const {
        if (!value_.valid() || index < 0) {
            return -1;
        }
        try {
            auto dim = value_["dimension"];
            if (!dim.valid()) {
                return -1;
            }
            auto arr = dim.as<pvxs::shared_array<const pvxs::Value>>();
            if (static_cast<size_t>(index) >= arr.size()) {
                return -1;
            }
            auto size_field = arr[index]["size"];
            if (!size_field.valid()) {
                return -1;
            }
            return size_field.as<int32_t>();
        } catch (const std::exception&) {
            return -1;
        }
    }

    rust::Vec<double> ValueWrapper::get_field_double_array(const std::string& field_name) const {
        if (!value_.valid()) {
            throw PvxsError("Value is not valid");
        }
        
        try {
            auto field = value_[field_name];
            if (!field.valid()) {
                throw PvxsError("Field '" + field_name + "' not found");
            }

            // Read the array element-type-agnostically and convert to double.
            // A plain `as<shared_array<const double>>()` does NOT element-convert
            // a Float32 (or integer) array — it yields an EMPTY array. Going via
            // `shared_array<const void>` + convertTo<const double> performs the
            // proper numeric conversion, so Float32[] BPM waveforms decode.
            pvxs::shared_array<const void> raw = field.as<pvxs::shared_array<const void>>();
            pvxs::shared_array<const double> arr = raw.convertTo<const double>();

            rust::Vec<double> result;
            for (size_t i = 0; i < arr.size(); ++i) {
                result.push_back(arr[i]);
            }
            return result;
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error getting array field '") + field_name + "': " + e.what());
        }
    }

    rust::Vec<int32_t> ValueWrapper::get_field_int32_array(const std::string& field_name) const {
        if (!value_.valid()) {
            throw PvxsError("Value is not valid");
        }
        
        try {
            auto field = value_[field_name];
            if (!field.valid()) {
                throw PvxsError("Field '" + field_name + "' not found");
            }
            
            // Get the shared_array from PVXS
            auto arr = field.as<pvxs::shared_array<const int32_t>>();
            
            // Convert to rust::Vec
            rust::Vec<int32_t> result;
            for (size_t i = 0; i < arr.size(); ++i) {
                result.push_back(arr[i]);
            }
            return result;
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error getting array field '") + field_name + "': " + e.what());
        }
    }

    rust::Vec<int64_t> ValueWrapper::get_field_int64_array(const std::string& field_name) const {
        if (!value_.valid()) {
            throw PvxsError("Value is not valid");
        }

        try {
            auto field = value_[field_name];
            if (!field.valid()) {
                throw PvxsError("Field '" + field_name + "' not found");
            }

            // Same element-converting path as get_field_double_array: read the
            // array untyped, then convertTo<int64_t>. Exact for uint8..int64
            // (NTTable timestamp columns are int64 and overflow a double).
            pvxs::shared_array<const void> raw = field.as<pvxs::shared_array<const void>>();
            pvxs::shared_array<const int64_t> arr = raw.convertTo<const int64_t>();

            rust::Vec<int64_t> result;
            for (size_t i = 0; i < arr.size(); ++i) {
                result.push_back(arr[i]);
            }
            return result;
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error getting array field '") + field_name + "': " + e.what());
        }
    }

    rust::Vec<rust::String> ValueWrapper::get_field_member_names(const std::string& field_name) const {
        if (!value_.valid()) {
            throw PvxsError("Value is not valid");
        }
        auto field = field_name.empty() ? value_ : value_[field_name];
        if (!field.valid()) {
            throw PvxsError("Field '" + field_name + "' not found");
        }
        rust::Vec<rust::String> names;
        for (auto member : field.ichildren()) {
            names.push_back(rust::String(field.nameOf(member)));
        }
        return names;
    }

    std::string ValueWrapper::get_field_type_name(const std::string& field_name) const {
        if (!value_.valid()) {
            throw PvxsError("Value is not valid");
        }
        auto field = field_name.empty() ? value_ : value_[field_name];
        if (!field.valid()) {
            throw PvxsError("Field '" + field_name + "' not found");
        }
        return field.type().name();
    }

    rust::Vec<int16_t> ValueWrapper::get_field_enum_array(const std::string& field_name) const {
        if (!value_.valid()) {
            throw PvxsError("Value is not valid");
        }
        
        try {
            auto field = value_[field_name];
            if (!field.valid()) {
                throw PvxsError("Field '" + field_name + "' not found");
            }
            
            // Get the shared_array from PVXS
            auto arr = field.as<pvxs::shared_array<const int16_t>>();
            
            // Convert to rust::Vec
            rust::Vec<int16_t> result;
            for (size_t i = 0; i < arr.size(); ++i) {
                result.push_back(arr[i]);
            }
            return result;
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error getting array field '") + field_name + "': " + e.what());
        }
    }

    rust::Vec<rust::String> ValueWrapper::get_field_string_array(const std::string& field_name) const {
        if (!value_.valid()) {
            throw PvxsError("Value is not valid");
        }
        
        try {
            auto field = value_[field_name];
            if (!field.valid()) {
                throw PvxsError("Field '" + field_name + "' not found");
            }
            
            // Get the shared_array from PVXS
            auto arr = field.as<pvxs::shared_array<const std::string>>();
            
            // Convert to rust::Vec
            rust::Vec<rust::String> result;
            for (size_t i = 0; i < arr.size(); ++i) {
                result.push_back(rust::String(arr[i]));
            }
            return result;
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error getting array field '") + field_name + "': " + e.what());
        }
    }

    // ============================================================================
    // ContextWrapper implementation
    // ============================================================================

    std::unique_ptr<ContextWrapper> ContextWrapper::from_env() {
        try {
            auto config = pvxs::client::Config::fromEnv();
            auto ctx = config.build();
            return std::make_unique<ContextWrapper>(std::move(ctx));
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error creating context from environment: ") + e.what());
        }
    }

    std::unique_ptr<ValueWrapper> ContextWrapper::get(
        const std::string& pv_name, 
        double timeout) {
        
        try {
            auto op = context_.get(pv_name).exec();
            auto result = op->wait(timeout);
            return std::make_unique<ValueWrapper>(std::move(result));
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error in get for '") + pv_name + "': " + e.what());
        }
    }

    void ContextWrapper::put(
        const std::string& pv_name,
        double value,
        double timeout) {
        
        try {
            context_.put(pv_name).build([value](pvxs::Value&& val) {
                val["value"] = value;
                return std::move(val);
            }).exec()->wait(timeout);
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error in put for '") + pv_name + "': " + e.what());
        }
    }

    void ContextWrapper::put(
        const std::string& pv_name,
        int32_t value,
        double timeout) {
        
        try {
            context_.put(pv_name).build([value](pvxs::Value&& val) {
                val["value"] = value;
                return std::move(val);
            }).exec()->wait(timeout);
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error in put for '") + pv_name + "': " + e.what());
        }
    }

    void ContextWrapper::put(
        const std::string& pv_name,
        const std::string& value,
        double timeout) {
        
        try {
            context_.put(pv_name).build([&value](pvxs::Value&& val) {
                val["value"] = value;
                return std::move(val);
            }).exec()->wait(timeout);
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error in put for '") + pv_name + "': " + e.what());
        }
    }

    void ContextWrapper::put(
        const std::string& pv_name,
        int16_t value,
        double timeout) {
        
        try {
            // For enums, we need to set value.index, not just value
            context_.put(pv_name).build([value](pvxs::Value&& val) {
                val["value.index"] = value;
                return std::move(val);
            }).exec()->wait(timeout);
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error in put for '") + pv_name + "': " + e.what());
        }
    }

    void ContextWrapper::put(
        const std::string& pv_name,
        const rust::Vec<double>& value,
        double timeout) {
        
        try {
            context_.put(pv_name).build([&value](pvxs::Value&& val) {
                // Convert rust::Vec to pvxs::shared_array
                pvxs::shared_array<double> arr(value.size());
                for (size_t i = 0; i < value.size(); ++i) {
                    arr[i] = value[i];
                }
                val["value"] = arr.freeze();
                return std::move(val);
            }).exec()->wait(timeout);
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error in put for '") + pv_name + "': " + e.what());
        }
    }

    void ContextWrapper::put(
        const std::string& pv_name,
        const rust::Vec<int32_t>& value,
        double timeout) {
        
        try {
            context_.put(pv_name).build([&value](pvxs::Value&& val) {
                // Convert rust::Vec to pvxs::shared_array
                pvxs::shared_array<int32_t> arr(value.size());
                for (size_t i = 0; i < value.size(); ++i) {
                    arr[i] = value[i];
                }
                val["value"] = arr.freeze();
                return std::move(val);
            }).exec()->wait(timeout);
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error in put for '") + pv_name + "': " + e.what());
        }
    }

    void ContextWrapper::put(
        const std::string& pv_name,
        const rust::Vec<int16_t>& value,
        double timeout) {
        
        try {
            context_.put(pv_name).build([&value](pvxs::Value&& val) {
                // Convert rust::Vec to pvxs::shared_array
                pvxs::shared_array<int16_t> arr(value.size());
                for (size_t i = 0; i < value.size(); ++i) {
                    arr[i] = value[i];
                }
                val["value"] = arr.freeze();
                return std::move(val);
            }).exec()->wait(timeout);
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error in put for '") + pv_name + "': " + e.what());
        }
    }

    void ContextWrapper::put(
        const std::string& pv_name,
        const rust::Vec<rust::String>& value,
        double timeout) {
        
        try {
            context_.put(pv_name).build([&value](pvxs::Value&& val) {
                // Convert rust::Vec<rust::String> to pvxs::shared_array<std::string>
                pvxs::shared_array<std::string> arr(value.size());
                for (size_t i = 0; i < value.size(); ++i) {
                    arr[i] = std::string(value[i]);
                }
                val["value"] = arr.freeze();
                return std::move(val);
            }).exec()->wait(timeout);
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error in put for '") + pv_name + "': " + e.what());
        }
    }

    std::unique_ptr<ValueWrapper> ContextWrapper::info(
        const std::string& pv_name,
        double timeout) {
        
        try {
            auto result = context_.info(pv_name).exec()->wait(timeout);
            return std::make_unique<ValueWrapper>(std::move(result));
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error in info for '") + pv_name + "': " + e.what());
        }
    }

    std::unique_ptr<RpcWrapper> ContextWrapper::rpc_create(const std::string& pv_name) {
        try {
            return std::make_unique<RpcWrapper>(context_, pv_name);
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error creating RPC for '") + pv_name + "': " + e.what());
        }
    }

    std::unique_ptr<MonitorWrapper> ContextWrapper::monitor(const std::string& pv_name) {
        try {
            return std::make_unique<MonitorWrapper>(context_, pv_name);
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error creating monitor for '") + pv_name + "': " + e.what());
        }
    }

    std::unique_ptr<MonitorBuilderWrapper> ContextWrapper::monitor_builder(const std::string& pv_name) {
        try {
            return std::make_unique<MonitorBuilderWrapper>(context_, pv_name);
        } catch (const std::exception& e) {
            throw PvxsError(std::string("Error creating monitor builder for '") + pv_name + "': " + e.what());
        }
    }

    // ============================================================================
    // Factory functions for Rust FFI
    // ============================================================================

    std::unique_ptr<ContextWrapper> create_context_from_env() {
        return ContextWrapper::from_env();
    }

    std::unique_ptr<ValueWrapper> context_get(ContextWrapper& ctx, rust::Str pv_name, double timeout) {
        return ctx.get(std::string(pv_name), timeout);
    }

    void context_put_double(ContextWrapper& ctx, rust::Str pv_name, double value, double timeout) {
        ctx.put(std::string(pv_name), value, timeout);
    }

    void context_put_int32(ContextWrapper& ctx, rust::Str pv_name, int32_t value, double timeout) { 
        ctx.put(std::string(pv_name), value, timeout);
    }

    void context_put_string(ContextWrapper& ctx, rust::Str pv_name, int32_t value, double timeout) {
        ctx.put(std::string(pv_name), value, timeout);
    }

    void context_put_string(ContextWrapper& ctx, rust::Str pv_name, rust::String value, double timeout) {
        ctx.put(std::string(pv_name), std::string(value), timeout);
    }

    void context_put_enum(ContextWrapper& ctx, rust::Str pv_name, int16_t value, double timeout) {
        ctx.put(std::string(pv_name), value, timeout);
    }

    void context_put_double_array(ContextWrapper& ctx, rust::Str pv_name, rust::Vec<double> value, double timeout) {
        ctx.put(std::string(pv_name), value, timeout);
    }

    void context_put_int32_array(ContextWrapper& ctx, rust::Str pv_name, rust::Vec<int32_t> value, double timeout) {
        ctx.put(std::string(pv_name), value, timeout);
    }

    void context_put_string_array(ContextWrapper& ctx, rust::Str pv_name, rust::Vec<rust::String> value, double timeout) {
        ctx.put(std::string(pv_name), value, timeout);
    }

    std::unique_ptr<ValueWrapper> context_info(ContextWrapper& ctx, rust::Str pv_name, double timeout) {
        return ctx.info(std::string(pv_name), timeout);
    }

    // ============================================================================
    // Value accessor functions for Rust FFI
    // ============================================================================

    bool value_is_valid(const ValueWrapper& val) {
        return val.valid();
    }

    rust::String value_to_string(const ValueWrapper& val) {
        return val.to_string();
    }

    double value_get_field_double(const ValueWrapper& val, rust::String field_name) {
        return val.get_field_double(std::string(field_name));
    }

    int32_t value_get_field_int32(const ValueWrapper& val, rust::String field_name) {
        return val.get_field_int32(std::string(field_name));
    }

    rust::String value_get_field_string(const ValueWrapper& val, rust::String field_name) {
        return val.get_field_string(std::string(field_name));
    }

    int16_t value_get_field_enum(const ValueWrapper& val, rust::String field_name) {
        return val.get_field_enum(std::string(field_name));
    }

    int32_t value_get_ntndarray_data_type(const ValueWrapper& val) {
        return val.get_ntndarray_data_type();
    }

    rust::Vec<uint8_t> value_get_ntndarray_bytes(const ValueWrapper& val) {
        return val.get_ntndarray_bytes();
    }

    int32_t value_get_ntndarray_ndim(const ValueWrapper& val) {
        return val.get_ntndarray_ndim();
    }

    int32_t value_get_ntndarray_dim_size(const ValueWrapper& val, int32_t index) {
        return val.get_ntndarray_dim_size(index);
    }

    rust::Vec<double> value_get_field_double_array(const ValueWrapper& val, rust::String field_name) {
        return val.get_field_double_array(std::string(field_name));
    }

    rust::Vec<int32_t> value_get_field_int32_array(const ValueWrapper& val, rust::String field_name) {
        return val.get_field_int32_array(std::string(field_name));
    }

    rust::Vec<int64_t> value_get_field_int64_array(const ValueWrapper& val, rust::String field_name) {
        return val.get_field_int64_array(std::string(field_name));
    }

    rust::Vec<rust::String> value_get_field_member_names(const ValueWrapper& val, rust::String field_name) {
        return val.get_field_member_names(std::string(field_name));
    }

    rust::String value_get_field_type_name(const ValueWrapper& val, rust::String field_name) {
        return rust::String(val.get_field_type_name(std::string(field_name)));
    }

    rust::Vec<int16_t> value_get_field_enum_array(const ValueWrapper& val, rust::String field_name) {
        return val.get_field_enum_array(std::string(field_name));
    }

    rust::Vec<rust::String> value_get_field_string_array(const ValueWrapper& val, rust::String field_name) {
        return val.get_field_string_array(std::string(field_name));
    }
} // namespace pvxs_wrapper