use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
#[derive(Default)]
struct Queue {
    id: i32,
    messages: Arc<Mutex<VecDeque<QueueMessage>>>,
    dead_letter_queue: bool,
    size: i32,
}
#[derive(Debug)]
struct QueueMessage {
    text: String,
    id: i32,
}
impl Queue {
    fn produce(&mut self, message: QueueMessage) {
        self.messages.lock().unwrap().push_front(message);
    }
    fn consume(&mut self) -> Option<QueueMessage> {
        match self.messages.lock().unwrap().pop_back() {
            Some(message) => Some(message),
            None => {
                return None;
            }
        }
    }
}
fn main() {
    let mut chinese_wok: Queue = Queue::default();
    //let oven_story: Queue = Queue::default();
    //let pasta_street: Queue = Queue::default();

    let my_order = QueueMessage {
        text: "Manchow noodles".to_string(),
        id: 1,
    };
    chinese_wok.produce(my_order);
    match chinese_wok.consume() {
        Some(message) => {
            println!("Order {:?} being currently worked on", message);
        }
        None => {
            println!("No orders left");
        }
    }
}
