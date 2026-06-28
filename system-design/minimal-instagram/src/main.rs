use std::collections::HashSet;

/// We need the following
/// Feed per user
/// posts per user
///

#[derive(Debug)]
struct Instagram {
    users: HashSet<i32>,
    posts: HashSet<i32>,
    user_posts: Vec<UserPosts>,
    user_following: Vec<UserFollowing>,
}
#[derive(Debug)]
struct UserPosts {
    id: i32,
    posts: Vec<i32>,
}
#[derive(Debug)]
struct UserFollowing {
    id: i32,
    following: Vec<i32>,
}
impl Instagram {
    fn new_user(&mut self, id: i32) {
        if !self.users.contains(&id) {
            self.users.insert(id);
            self.user_posts.push(UserPosts { id, posts: vec![] });
            self.user_following.push(UserFollowing {
                id,
                following: vec![],
            });
            println!("created user with user id {}", id);
        } else {
            println!("user id {} already exists in user list", id);
        }
    }
    fn new_post(&mut self, user_id: i32, post_id: i32) {
        if self.users.contains(&user_id) {
            println!(
                "user id {} exists in user list, creating post {}",
                &user_id, &post_id
            );
        } else {
            println!("user id {} doesnt exists in user list", &user_id);
            return;
        }

        if !self.posts.contains(&post_id) {
            self.posts.insert(post_id);
            for item in self.user_posts.iter_mut() {
                if item.id == user_id {
                    item.posts.push(post_id);
                    break;
                }
            }
            println!(
                "created post with post id {} for user with user id {}",
                post_id, user_id
            );
        } else {
            println!("post id {} already exists in post list", &post_id);
        }
    }
    fn new_follow(&mut self, user_id: i32, following_id: i32) {
        if !self.users.contains(&user_id) {
            println!("user id {} does NOT exists in user list", &user_id);
            return;
        }
        if self.users.contains(&following_id) {
            println!("following id {} exists in user list", &following_id);
            for item in self.user_following.iter_mut() {
                if item.id == user_id {
                    item.following.push(following_id);
                    break;
                }
            }
            println!(
                "user with id {} will now be following the user with user id {}",
                user_id, following_id
            );
        } else {
            println!("the following id {} does not even exist", &following_id);
        }
    }
    fn get_feed(&mut self, user_id: i32) {
        for following_list in self.user_following.iter() {
            if following_list.id == user_id {
                for following_user in following_list.following.iter() {
                    for post in self.user_posts.iter() {
                        if &post.id == following_user {
                            for i in post.posts.iter() {
                                println!(" Post: {}", i);
                            }
                        }
                    }
                }
            }
        }
    }
}
fn main() {
    let mut instagram = Instagram {
        users: HashSet::new(),
        posts: HashSet::new(),
        user_posts: vec![],
        user_following: vec![],
    };
    let user_id_list = vec![4, 2, 1, 6, 7, 7];
    let post_id_list = vec![3, 9, 1, 2, 7, 7];
    let post_id_list2 = vec![30, 90, 10, 20, 70, 70];
    for id in user_id_list {
        instagram.new_user(id);
    }
    for post_id in post_id_list {
        instagram.new_post(1, post_id);
    }
    for post_id in post_id_list2 {
        instagram.new_post(7, post_id);
    }
    instagram.new_follow(6, 7);
    instagram.new_follow(1, 7);
    instagram.new_follow(1, 1);
    instagram.new_follow(3, 7);
    instagram.new_follow(10, 7);
    instagram.get_feed(1);
    // println!("{:?}", instagram);
}
