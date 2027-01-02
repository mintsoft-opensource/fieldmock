//! 맵의 항목을 변수 노드로 보인다. 값은 노드에 두지 않고 읽을 때마다 `Bank` 에서 가져온다.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use fieldmock_core::{Access, DataType, Map, Point, Value};
use opcua::server::address_space::{AccessLevel, AddressSpace, VariableBuilder, read_node_value};
use opcua::server::diagnostics::NamespaceMetadata;
use opcua::server::node_manager::memory::{InMemoryNodeManager, InMemoryNodeManagerImpl, InMemoryNodeManagerImplBuilder};
use opcua::server::node_manager::{ParsedReadValueId, RequestContext, ServerContext, WriteNode};
use opcua::server::{CreateMonitoredItem, SubscriptionCache};
use opcua::sync::{Mutex, RwLock};
use opcua::types::{
    AttributeId, ByteString, DataTypeId, DataValue, DateTime, NodeId, NumericRange, ObjectId, QualifiedName, StatusCode,
    TimestampsToReturn, Variant,
};

use super::{APPLICATION_URI, MAX_NAMESPACE, node_id, physical, raw_value};
use crate::bank::{Bank, Fault};
use crate::fault::{Act, Want};
use crate::protocol::Context;

pub type Manager = InMemoryNodeManager<Nodes>;
type Later<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 노드가 가리키는 항목. 맵 안의 순서로 찾고, 맵이 막 바뀌었으면 이름으로 다시 찾는다.
type Index = HashMap<NodeId, (usize, String)>;

#[derive(Clone)]
pub struct Nodes {
    ctx: Context,
    index: Arc<RwLock<Index>>,
}

impl Nodes {
    pub fn new(ctx: Context) -> Self {
        Nodes {
            ctx,
            index: Arc::default(),
        }
    }

    /// 네임스페이스 1–99 를 모두 맡는다. 목록(`NamespaceArray`)에는 맵이 쓰는 데까지만 올린다.
    pub fn builder(&self) -> impl InMemoryNodeManagerImplBuilder<Impl = Nodes> + 'static {
        let nodes = self.clone();
        move |_: ServerContext, space: &mut AddressSpace| {
            for index in 1..=MAX_NAMESPACE {
                space.add_namespace(&namespace_uri(index), index);
            }
            nodes
        }
    }

    fn with_point<R>(&self, bank: &mut Bank, id: &NodeId, run: impl FnOnce(&mut Bank, &Point) -> R) -> Option<R> {
        let index = self.index.read();
        let (row, name) = index.get(id)?;
        let point = bank.map.points.get(*row).filter(|point| point.name == *name);
        let point = point.or_else(|| bank.map.point(name))?.clone();
        Some(run(bank, &point))
    }

    /// 이 요청을 기기 고장으로 거절해야 하는지
    fn refuses(&self, want: Want) -> bool {
        matches!(self.ctx.act(|_| true, want), Act::Refuse(_))
    }

    fn values(&self, ids: &[&NodeId]) -> Vec<DataValue> {
        let read = self.ctx.only(|_, bank| {
            let one = |id: &&NodeId| self.with_point(bank, id, |bank, point| raw(bank, point));
            ids.iter().map(one).collect::<Vec<_>>()
        });
        let now = DateTime::now();
        read.unwrap_or_else(|| vec![None; ids.len()])
            .into_iter()
            .map(|value| match value {
                Some(value) => DataValue {
                    value: Some(value),
                    status: Some(StatusCode::Good),
                    source_timestamp: Some(now),
                    server_timestamp: Some(now),
                    ..DataValue::default()
                },
                None => failure(StatusCode::BadNodeIdUnknown),
            })
            .collect()
    }

    fn set(&self, id: &NodeId, value: &Variant) -> StatusCode {
        let written = self.ctx.only(|_, bank| {
            self.with_point(bank, id, |bank, point| {
                let Some(value) = from_variant(value, point) else {
                    return StatusCode::BadTypeMismatch;
                };
                match bank.set(&point.name, &value) {
                    Ok(()) => StatusCode::Good,
                    Err(Fault::ReadOnly) => StatusCode::BadNotWritable,
                    Err(Fault::Unmapped) => StatusCode::BadNodeIdUnknown,
                    Err(Fault::Invalid) => StatusCode::BadOutOfRange,
                }
            })
        });
        written.flatten().unwrap_or(StatusCode::BadNodeIdUnknown)
    }

    fn read(
        &self,
        context: &RequestContext,
        space: &RwLock<AddressSpace>,
        wanted: &[&ParsedReadValueId],
        max_age: f64,
        timestamps: TimestampsToReturn,
    ) -> Vec<DataValue> {
        let space = space.read();
        let ids: Vec<&NodeId> = wanted.iter().map(|item| &item.node_id).collect();
        let is_value = |item: &&ParsedReadValueId| item.attribute_id == AttributeId::Value;
        let values = if wanted.iter().any(is_value) {
            if self.refuses(Want::Read) {
                return wanted.iter().map(|_| failure(StatusCode::BadDeviceFailure)).collect();
            }
            self.values(&ids)
        } else {
            vec![DataValue::default(); ids.len()]
        };
        wanted
            .iter()
            .zip(values)
            .map(|(item, value)| match space.validate_node_read(context, item) {
                Err(status) => failure(status),
                Ok(_) if is_value(item) => cut(value, &item.index_range, timestamps),
                Ok(node) => read_node_value(node, context, item, max_age, timestamps),
            })
            .collect()
    }
}

/// 트레이트가 `async_trait` 로 만들어져 있어 그 매크로가 펼치는 모양을 손으로 적는다.
impl InMemoryNodeManagerImpl for Nodes {
    fn init<'a, 'b, 'f>(&'a self, _space: &'b mut AddressSpace, _context: ServerContext) -> Later<'f, ()>
    where
        'a: 'f,
        'b: 'f,
        Self: 'f,
    {
        Box::pin(async {})
    }

    fn name(&self) -> &str {
        "fieldmock"
    }

    fn namespaces(&self) -> Vec<NamespaceMetadata> {
        let highest = self.index.read().keys().map(|id| id.namespace).fold(2, u16::max);
        let one = |index| NamespaceMetadata {
            namespace_uri: namespace_uri(index),
            namespace_index: index,
            ..NamespaceMetadata::default()
        };
        (1..=highest).map(one).collect()
    }

    fn read_values<'a, 'b, 'c, 'd, 'e, 'f>(
        &'a self,
        context: &'b RequestContext,
        space: &'c RwLock<AddressSpace>,
        wanted: &'d [&'e ParsedReadValueId],
        max_age: f64,
        timestamps: TimestampsToReturn,
    ) -> Later<'f, Vec<DataValue>>
    where
        'a: 'f,
        'b: 'f,
        'c: 'f,
        'd: 'f,
        'e: 'f,
        Self: 'f,
    {
        Box::pin(async move { self.read(context, space, wanted, max_age, timestamps) })
    }

    /// 뒤이은 값은 `Space::sample` 이 보낸다.
    fn create_value_monitored_items<'a, 'b, 'c, 'd, 'e, 'g, 'f>(
        &'a self,
        context: &'b RequestContext,
        space: &'c RwLock<AddressSpace>,
        items: &'d mut [&'e mut &'g mut CreateMonitoredItem],
    ) -> Later<'f, ()>
    where
        'a: 'f,
        'b: 'f,
        'c: 'f,
        'd: 'f,
        'e: 'f,
        'g: 'f,
        Self: 'f,
    {
        Box::pin(async move {
            let wanted: Vec<_> = items.iter().map(|item| item.item_to_monitor()).collect();
            let values = self.read(context, space, &wanted, 0.0, TimestampsToReturn::Both);
            for (item, value) in items.iter_mut().zip(values) {
                match value.status() {
                    status @ (StatusCode::BadNodeIdUnknown | StatusCode::BadAttributeIdInvalid) => item.set_status(status),
                    _ => {
                        item.set_initial_value(value);
                        item.set_status(StatusCode::Good);
                    }
                }
            }
        })
    }

    fn write<'a, 'b, 'c, 'd, 'e, 'f>(
        &'a self,
        context: &'b RequestContext,
        space: &'c RwLock<AddressSpace>,
        items: &'d mut [&'e mut WriteNode],
    ) -> Later<'f, Result<(), StatusCode>>
    where
        'a: 'f,
        'b: 'f,
        'c: 'f,
        'd: 'f,
        'e: 'f,
        Self: 'f,
    {
        Box::pin(async move {
            let refuses = self.refuses(Want::Write);
            let mut space = space.write();
            let types = context.type_tree.read();
            for item in items {
                let wanted = item.value();
                let status = match space.validate_node_write(context, wanted, &*types) {
                    _ if refuses => StatusCode::BadDeviceFailure,
                    Err(status) => status,
                    Ok(_) if wanted.attribute_id != AttributeId::Value => StatusCode::BadNotWritable,
                    Ok(_) if wanted.index_range.has_range() => StatusCode::BadWriteNotSupported,
                    Ok(_) => match &wanted.value.value {
                        Some(value) => self.set(&wanted.node_id, value),
                        None => StatusCode::BadTypeMismatch,
                    },
                };
                item.set_status(status);
            }
            Ok(())
        })
    }
}

/// 떠 있는 서버의 노드와 구독
pub struct Space {
    ctx: Context,
    nodes: Nodes,
    manager: Arc<Manager>,
    subscriptions: Arc<SubscriptionCache>,
    revision: Mutex<Option<u64>>,
}

impl Space {
    pub fn new(ctx: Context, nodes: Nodes, manager: Arc<Manager>, subscriptions: Arc<SubscriptionCache>) -> Self {
        Space {
            ctx,
            nodes,
            manager,
            subscriptions,
            revision: Mutex::new(None),
        }
    }

    pub fn context(&self) -> &Context {
        &self.ctx
    }

    /// 맵이 바뀌었으면 노드를 다시 만든다.
    pub fn refresh(&self) {
        let mut seen = self.revision.lock();
        let changed = self.ctx.only(|device, bank| {
            let map = (*seen != Some(bank.revision)).then(|| bank.map.clone());
            map.map(|map| (bank.revision, device.name.clone(), map))
        });
        if let Some((revision, name, map)) = changed.flatten() {
            self.rebuild(&name, &map);
            *seen = Some(revision);
        }
    }

    fn rebuild(&self, name: &str, map: &Map) {
        let folder = NodeId::new(1, ByteString::from(b"device".to_vec()));
        let mut next = Index::new();
        let gone: Vec<NodeId>;
        {
            let mut space = self.manager.address_space().write();
            let mut index = self.nodes.index.write();
            for id in index.keys().chain([&folder]) {
                space.delete(id, true);
            }
            space.add_folder(&folder, QualifiedName::new(1, name), name, &ObjectId::ObjectsFolder.into());
            for (row, point) in map.points.iter().enumerate() {
                let Ok(id) = node_id(&point.at) else { continue };
                if next.contains_key(&id) {
                    continue;
                }
                let variable = VariableBuilder::new(&id, QualifiedName::new(id.namespace, point.name.as_str()), point.name.as_str())
                    .description(point.description.as_str())
                    .data_type(data_type(point.data_type))
                    .value_rank(-1)
                    .access_level(access(point))
                    .user_access_level(access(point))
                    .minimum_sampling_interval(100.0)
                    .has_type_definition(opcua::types::VariableTypeId::BaseDataVariableType)
                    .organized_by(folder.clone());
                variable.insert(&mut *space);
                next.insert(id, (row, point.name.clone()));
            }
            gone = index.keys().filter(|id| !next.contains_key(id)).cloned().collect();
            *index = next;
        }
        let gone = gone
            .iter()
            .map(|id| (failure(StatusCode::BadNodeIdUnknown), id, AttributeId::Value));
        self.subscriptions.notify_data_change(gone);
    }

    /// 구독된 노드의 지금 값을 넘긴다. 바뀌지 않은 값은 라이브러리가 거른다.
    pub fn sample(&self) {
        let ids: Vec<NodeId> = self.nodes.index.read().keys().cloned().collect();
        self.subscriptions
            .maybe_notify(ids.iter().map(|id| (id, AttributeId::Value)), |id, _, _, _| {
                self.nodes.values(&[id]).pop()
            });
    }
}

fn namespace_uri(index: u16) -> String {
    match index {
        1 => APPLICATION_URI.into(),
        _ => format!("urn:fieldmock:ns{index}"),
    }
}

fn failure(status: StatusCode) -> DataValue {
    DataValue {
        status: Some(status),
        ..DataValue::default()
    }
}

/// 요청한 범위와 시각만 남긴다.
fn cut(mut value: DataValue, range: &NumericRange, timestamps: TimestampsToReturn) -> DataValue {
    if range.has_range()
        && let Some(whole) = value.value.take()
    {
        match (&whole, whole.range_of(range)) {
            (Variant::String(_), Ok(part)) => value.value = Some(part),
            (Variant::String(_), Err(status)) => return failure(status),
            _ => return failure(StatusCode::BadIndexRangeNoData),
        }
    }
    if !matches!(timestamps, TimestampsToReturn::Source | TimestampsToReturn::Both) {
        value.source_timestamp = None;
    }
    if !matches!(timestamps, TimestampsToReturn::Server | TimestampsToReturn::Both) {
        value.server_timestamp = None;
    }
    value
}

fn access(point: &Point) -> AccessLevel {
    match point.access {
        Access::R => AccessLevel::CURRENT_READ,
        Access::Rw => AccessLevel::CURRENT_READ | AccessLevel::CURRENT_WRITE,
    }
}

fn data_type(kind: DataType) -> DataTypeId {
    match kind {
        DataType::Bool => DataTypeId::Boolean,
        DataType::Int8 => DataTypeId::SByte,
        DataType::Uint8 => DataTypeId::Byte,
        DataType::Int16 => DataTypeId::Int16,
        DataType::Uint16 => DataTypeId::UInt16,
        DataType::Int32 => DataTypeId::Int32,
        DataType::Uint32 => DataTypeId::UInt32,
        DataType::Int64 => DataTypeId::Int64,
        DataType::Uint64 => DataTypeId::UInt64,
        DataType::Float32 => DataTypeId::Float,
        DataType::Float64 => DataTypeId::Double,
        DataType::String => DataTypeId::String,
    }
}

/// 배율을 적용하기 전의 값을 항목의 타입으로
fn raw(bank: &Bank, point: &Point) -> Variant {
    to_variant(point.data_type, &raw_value(bank, point))
}

pub(super) fn to_variant(kind: DataType, value: &Value) -> Variant {
    let whole = value.as_i128().unwrap_or(0);
    let real = value.as_f64().unwrap_or(0.0);
    match kind {
        DataType::Bool => Variant::Boolean(value.as_bool().unwrap_or(false)),
        DataType::Int8 => Variant::SByte(whole as i8),
        DataType::Uint8 => Variant::Byte(whole as u8),
        DataType::Int16 => Variant::Int16(whole as i16),
        DataType::Uint16 => Variant::UInt16(whole as u16),
        DataType::Int32 => Variant::Int32(whole as i32),
        DataType::Uint32 => Variant::UInt32(whole as u32),
        DataType::Int64 => Variant::Int64(whole as i64),
        DataType::Uint64 => Variant::UInt64(whole as u64),
        DataType::Float32 => Variant::Float(real as f32),
        DataType::Float64 => Variant::Double(real),
        DataType::String => Variant::String(value.to_string().into()),
    }
}

/// 받은 값을 배율이 적용된 실제 값으로. 항목의 타입과 다르면 `None`.
fn from_variant(value: &Variant, point: &Point) -> Option<Value> {
    plain(value, point.data_type).map(|value| physical(point, value))
}

/// 받은 값 그대로. 타입이 다르면 `None`.
pub(super) fn plain(value: &Variant, wanted: DataType) -> Option<Value> {
    let (kind, value) = match value {
        Variant::Boolean(value) => (DataType::Bool, Value::Bool(*value)),
        Variant::SByte(value) => (DataType::Int8, Value::Int((*value).into())),
        Variant::Byte(value) => (DataType::Uint8, Value::Int((*value).into())),
        Variant::Int16(value) => (DataType::Int16, Value::Int((*value).into())),
        Variant::UInt16(value) => (DataType::Uint16, Value::Int((*value).into())),
        Variant::Int32(value) => (DataType::Int32, Value::Int((*value).into())),
        Variant::UInt32(value) => (DataType::Uint32, Value::Int((*value).into())),
        Variant::Int64(value) => (DataType::Int64, Value::Int(*value)),
        Variant::UInt64(value) => (DataType::Uint64, Value::Uint(*value)),
        Variant::Float(value) => (DataType::Float32, Value::Float((*value).into())),
        Variant::Double(value) => (DataType::Float64, Value::Float(*value)),
        Variant::String(value) => (DataType::String, Value::Text(value.as_ref().to_string())),
        _ => return None,
    };
    (kind == wanted).then_some(value)
}
