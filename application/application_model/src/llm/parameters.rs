use std::collections::HashMap;

use common::{app_error::AppError, string_helper::ordinal_ignore_case_key};

/// 提示词参数的比较方式由调用方决定，不改变模板和参数值。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LlmParameterComparison {
    #[default]
    Ordinal,
    OrdinalIgnoreCase,
}

/// 带比较方式的模板参数字典，null 与缺失键保持区别。
#[derive(Clone, Debug, Default)]
pub struct LlmParameters {
    values: HashMap<String, Option<String>>,
    comparison: LlmParameterComparison,
}

impl LlmParameters {
    pub fn new(comparison: LlmParameterComparison) -> Self {
        Self {
            values: HashMap::new(),
            comparison,
        }
    }

    /// 转换现有字典时拒绝比较后重名的键，与源字典构造行为一致。
    pub fn from_map(
        values: HashMap<String, Option<String>>,
        comparison: LlmParameterComparison,
    ) -> Result<Self, AppError> {
        let mut parameters = Self::new(comparison);
        validate_names(values.keys().map(String::as_str))?;
        for (key, value) in values {
            parameters.values.insert(parameters.key(&key), value);
        }
        Ok(parameters)
    }

    /// 按所选比较方式赋值，存在等价键时替换原值。
    pub fn insert(
        &mut self,
        key: impl AsRef<str>,
        value: Option<String>,
    ) -> Option<Option<String>> {
        self.values.insert(self.key(key.as_ref()), value)
    }

    pub fn get(&self, key: &str) -> Option<&Option<String>> {
        self.values.get(&self.key(key))
    }

    pub fn into_ignore_case(self) -> Result<Self, AppError> {
        if self.comparison == LlmParameterComparison::OrdinalIgnoreCase {
            Ok(self)
        } else {
            Self::from_map(self.values, LlmParameterComparison::OrdinalIgnoreCase)
        }
    }

    pub fn comparison(&self) -> LlmParameterComparison {
        self.comparison
    }

    fn key(&self, key: &str) -> String {
        match self.comparison {
            LlmParameterComparison::Ordinal => key.to_owned(),
            LlmParameterComparison::OrdinalIgnoreCase => ordinal_ignore_case_key(key),
        }
    }
}

impl From<HashMap<String, Option<String>>> for LlmParameters {
    fn from(values: HashMap<String, Option<String>>) -> Self {
        Self {
            values,
            comparison: LlmParameterComparison::Ordinal,
        }
    }
}

/// 保留参数拼写并报告仅大小写不同的第一对名称。
pub fn validate_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<(), AppError> {
    let mut seen = HashMap::new();
    for name in names {
        let previous = seen.entry(ordinal_ignore_case_key(name)).or_insert(name);
        if *previous != name {
            return Err(AppError::bad_request(format!(
                "参数名“{previous}”和“{name}”仅大小写不同，请统一拼写"
            )));
        }
    }
    Ok(())
}
